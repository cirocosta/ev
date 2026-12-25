//! What the feed has on screen: the rows its last layout presented and
//! the text each one painted, read back from their chunks (the fixed
//! shaper's glyph is its character), in window coordinates. A test that
//! asserts on these fails when a painter stops drawing a word, which a
//! test of the data plane's rows cannot see.

use ev_draw::geom::Rect;
use ev_live::RowBody;

use super::Rig;

/// One text a row painted: where its first line starts, in window
/// coordinates, its lines, and its characters.
#[derive(Clone, Debug)]
pub struct Placed {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub lines: usize,
    pub text: String,
    /// The palette slot of its first glyph's ink, when it is indexed.
    pub ink: Option<u8>,
    /// Its lines as laid out (wrapped), each with its top from `y`.
    pub rows: Vec<(f32, String)>,
}

/// A row the feed presented, with the texts its chunk holds.
#[derive(Clone, Debug)]
pub struct Shown {
    pub id: u64,
    pub index: usize,
    pub rect: Rect,
    pub texts: Vec<Placed>,
}

impl Shown {
    /// The row's texts in paint order, joined by ` | `.
    pub fn line(&self) -> String {
        self.texts
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn has(&self, needle: &str) -> bool {
        self.texts.iter().any(|t| t.text.contains(needle))
    }

    /// The first text that contains `needle`.
    pub fn text(&self, needle: &str) -> Option<&Placed> {
        self.texts.iter().find(|t| t.text.contains(needle))
    }
}

/// The rows of the open tab's feed that the last layout presented, in
/// order. Placeholders have no texts.
pub fn shown(rig: &mut Rig) -> Vec<Shown> {
    let Some(feed) = rig.desk().feed() else {
        return Vec::new();
    };
    feed.view()
        .surface()
        .shown_rows()
        .map(|row| Shown {
            id: row.id,
            index: row.index,
            rect: row.rect,
            texts: row
                .chunk
                .map(|chunk| {
                    chunk
                        .texts()
                        .iter()
                        .map(|t| Placed {
                            x: row.rect.x + t.origin.x,
                            y: row.rect.y + t.origin.y,
                            width: t.lines.size.w,
                            height: t.lines.size.h,
                            lines: t.lines.lines.len(),
                            rows: t
                                .lines
                                .lines
                                .iter()
                                .map(|line| {
                                    let glyphs = t.shaped.glyphs();
                                    let range =
                                        line.glyphs.start as usize..line.glyphs.end as usize;
                                    (
                                        line.top,
                                        glyphs[range]
                                            .iter()
                                            .filter_map(|g| char::from_u32(g.glyph))
                                            .collect(),
                                    )
                                })
                                .collect(),
                            ink: t.shaped.glyphs().first().and_then(|g| {
                                match t.shaped.style(g.run).paint {
                                    ev_draw::color::Paint::Indexed { index, .. } => Some(index.0),
                                    ev_draw::color::Paint::Literal(_) => None,
                                }
                            }),
                            text: t
                                .shaped
                                .glyphs()
                                .iter()
                                .filter_map(|g| char::from_u32(g.glyph))
                                .collect(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

/// Every presented row's [`Shown::line`], one per line: what a failed
/// assertion prints.
pub fn dump(rig: &mut Rig) -> String {
    shown(rig)
        .iter()
        .map(|s| format!("{:>3} {:>6.1} {}", s.index, s.rect.y, s.line()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The presented row of `id`, if the last layout showed it.
pub fn row(rig: &mut Rig, id: u64) -> Option<Shown> {
    shown(rig).into_iter().find(|s| s.id == id)
}

/// `(index, id)` of the snapshot's rows whose body `pick` likes.
pub fn rows_where(rig: &mut Rig, pick: impl Fn(&RowBody) -> bool) -> Vec<(usize, u64)> {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| pick(&r.body))
        .map(|(at, r)| (at, r.id.0))
        .collect()
}

/// Scrolls the feed so the row of `id` shows, opening what hides it, and
/// draws until the window rests.
pub fn reveal(rig: &mut Rig, id: u64) {
    struct Frames;
    impl ev_ui::FrameRequest for Frames {
        fn request_frame(&mut self) {}
    }
    if let Some(feed) = rig.desk().feed() {
        feed.jump_to_row(id, &mut Frames);
    }
    rig.nudge();
}

/// Reveals the row of `id` and returns what it painted.
pub fn painted(rig: &mut Rig, id: u64) -> Shown {
    reveal(rig, id);
    let dump = dump(rig);
    row(rig, id).unwrap_or_else(|| panic!("row {id} is not on screen:\n{dump}"))
}

/// The window point of the first place, probing every 2 points, where the
/// presented row of `id` has the hit region `hit`.
pub fn hit_point(rig: &mut Rig, id: u64, hit: ev_desk::feed::hit::Hit) -> Option<(f32, f32)> {
    let feed = rig.desk().feed()?;
    let surface = feed.view().surface();
    let view = surface.shown_viewport();
    let row = surface.shown_rows().find(|r| r.id == id)?;
    let chunk = row.chunk?;
    let size = chunk.size();
    let mut y = 1.0;
    while y < size.h {
        let mut x = 1.0;
        while x < size.w {
            let (wx, wy) = (row.rect.x + x, row.rect.y + y);
            let inside = wy > view.y && wy < view.y + view.h;
            if inside && chunk.hit(ev_draw::geom::Point::new(x, y)) == Some(hit.id()) {
                return Some((wx, wy));
            }
            x += 2.0;
        }
        y += 2.0;
    }
    None
}

/// Reveals the row of `id` and clicks it with the pointer where its hit
/// region `hit` is.
pub fn click_on(rig: &mut Rig, id: u64, hit: ev_desk::feed::hit::Hit) {
    reveal(rig, id);
    let (x, y) = hit_point(rig, id, hit)
        .unwrap_or_else(|| panic!("row {id} has no {hit:?} region on screen"));
    rig.click(x, y);
}

pub fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

pub fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

pub fn role_rects(rig: &Rig, role: ev_ui::Role, label: &str) -> Vec<Rect> {
    rig.script
        .handler()
        .geometry()
        .iter()
        .filter(|n| n.role() == role && n.label() == label)
        .map(|n| n.rect())
        .collect()
}

pub fn role_rect(rig: &Rig, role: ev_ui::Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

pub fn last_role_rect(rig: &Rig, role: ev_ui::Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .rev()
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

pub fn label_rect(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect())
}
