use super::{Diagram, Kind};
use crate::{Anchor, Font, Item, Measure, Paint, Role, Scene, Seg, Stroke, Weight};
use crate::{
    draw::{rect, text},
    scene::pt,
};

const NAME: Font = Font::sans(14., Weight::Semibold);
const SMALL: Font = Font::sans(13., Weight::Semibold);
const BODY: Font = Font::sans(13., Weight::Regular);
const MONO: Font = Font {
    size: 12.,
    weight: Weight::Regular,
    mono: true,
    italic: false,
};
#[derive(Clone, Default)]
struct Box {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rows: Vec<String>,
}
fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}
fn width(s: &str, font: Font, m: &dyn Measure) -> f64 {
    f64::from(m.width(s, font))
}
fn wrap(s: &str, columns: usize) -> Vec<String> {
    let mut out = Vec::new();
    let decoded = crate::label::decode_entities(s);
    for line in decoded.split('\n') {
        let chars: Vec<_> = line.chars().collect();
        if chars.is_empty() {
            out.push(String::new());
        }
        out.extend(chars.chunks(columns).map(|chunk| chunk.iter().collect()));
    }
    out
}
fn widest(rows: &[String], font: Font, m: &dyn Measure) -> f64 {
    rows.iter().map(|s| width(s, font, m)).fold(0., f64::max)
}
fn role(kind: Kind) -> Role {
    match kind {
        Kind::Ui => Role::Surface,
        Kind::Processor => Role::Processor,
        Kind::Command => Role::Command,
        Kind::ReadModel => Role::ReadModel,
        Kind::Event => Role::Event,
    }
}
fn frame_rect(b: &Box, fill: Role) -> Item {
    rect(
        b.x,
        b.y,
        b.w,
        b.h,
        4.,
        Some(Paint {
            role: fill,
            alpha: 0.22,
        }),
        Some(Stroke::solid(Role::Border, 1.)),
    )
}
fn rows(scene: &mut Scene, rows: &[String], x: f64, y: f64, font: Font) {
    let step = f64::from(font.line_height());
    for (i, row) in rows.iter().enumerate() {
        scene.items.push(text(
            x,
            y + step * (count(i) + 0.5),
            row.clone(),
            font,
            Role::Text,
            Anchor::Start,
        ));
    }
}
/// Lays out source-ordered frames, namespace lanes and attached cards natively.
pub fn draw(d: &Diagram, measure: &dyn Measure) -> Scene {
    let mut scene = Scene::default();
    let label_column = d
        .lanes
        .iter()
        .map(|l| width(&l.label, SMALL, measure))
        .fold(0., f64::max)
        + 24.;
    let (mut boxes, mut heights) = place(d, measure);
    let content_right = boxes.iter().map(|b| b.x + b.w).fold(0., f64::max);
    let lane_width = label_column + content_right + 12.;
    let title_rows = d.title.as_deref().map(|s| wrap(s, 100)).unwrap_or_default();
    let title_height = count(title_rows.len()) * 24.;
    let mut y = 8.
        + if title_rows.is_empty() {
            0.
        } else {
            title_height + 12.
        };
    let mut tops = Vec::new();
    for (i, lane) in d.lanes.iter().enumerate() {
        heights[i] += 24.;
        tops.push(y);
        scene.items.push(rect(
            8.,
            y,
            lane_width,
            heights[i],
            4.,
            Some(Paint::solid(Role::SurfaceAlt)),
            None,
        ));
        scene.items.push(text(
            20.,
            y + heights[i] / 2.,
            lane.label.clone(),
            SMALL,
            Role::Muted,
            Anchor::Start,
        ));
        y += heights[i] + 8.;
    }
    if !d.lanes.is_empty() {
        y -= 8.;
    }
    for (i, b) in boxes.iter_mut().enumerate() {
        let lane = d.frames[i].lane;
        b.x += 8. + label_column;
        b.y = tops[lane] + (heights[lane] - b.h) / 2.;
    }
    for &(s, t) in &d.relations {
        if s != t {
            edge(
                &mut scene,
                &boxes[s],
                &boxes[t],
                d.frames[s].lane == d.frames[t].lane,
            );
        }
    }
    for (i, b) in boxes.iter().enumerate() {
        scene.items.push(frame_rect(b, role(d.frames[i].kind)));
        scene.items.push(text(
            b.x + b.w / 2.,
            b.y + 20.5,
            d.frames[i].name.clone(),
            NAME,
            Role::Text,
            Anchor::Middle,
        ));
        rows(&mut scene, &b.rows, b.x + 12., b.y + 37., MONO);
    }
    let cards_right = cards(d, &mut scene, &mut y, measure);
    let title_width = widest(&title_rows, Font::sans(16., Weight::Semibold), measure);
    let lane_width = if d.lanes.is_empty() { 0. } else { lane_width };
    scene.width = crate::f32_of(lane_width.max(cards_right).max(title_width) + 16.);
    scene.height = crate::f32_of((y + 8.).max(16.));
    for (i, row) in title_rows.into_iter().enumerate() {
        scene.items.push(text(
            f64::from(scene.width) / 2.,
            20. + count(i) * 24.,
            row,
            Font::sans(16., Weight::Semibold),
            Role::Text,
            Anchor::Middle,
        ));
    }
    scene
}
fn place(d: &Diagram, measure: &dyn Measure) -> (Vec<Box>, Vec<f64>) {
    let mut boxes: Vec<Box> = Vec::new();
    let mut heights: Vec<f64> = vec![0.; d.lanes.len()];
    let mut right = vec![f64::NEG_INFINITY; d.lanes.len()];
    for (i, f) in d.frames.iter().enumerate() {
        let rows = f
            .data
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| wrap(s, 48))
            .unwrap_or_default();
        let w = (width(&f.name, NAME, measure).max(widest(&rows, MONO, measure)) + 24.).max(96.);
        let h = 41.
            + if rows.is_empty() {
                0.
            } else {
                6. + count(rows.len()) * 18.
            };
        let x = boxes.last().map_or(0., |prev| {
            if d.frames[i - 1].lane == f.lane {
                right[f.lane] + 16.
            } else {
                (prev.x + (prev.w / 2.).max(prev.w - 80.)).max(right[f.lane] + 16.)
            }
        });
        right[f.lane] = x + w;
        heights[f.lane] = heights[f.lane].max(h);
        boxes.push(Box {
            x,
            y: 0.,
            w,
            h,
            rows,
        });
    }
    (boxes, heights)
}
fn heading(d: &Diagram, prefix: &str, id: &str) -> String {
    let name = d
        .frames
        .iter()
        .find(|f| f.id == id)
        .map_or("", |f| f.name.as_str());
    format!("{prefix} - {id} {name}").trim_end().to_string()
}
fn card(scene: &mut Scene, heading: &str, body: &[String], y: &mut f64, m: &dyn Measure) -> f64 {
    let heads = wrap(heading, 80);
    let head_h = count(heads.len()) * 20.;
    let w = widest(&heads, SMALL, m).max(widest(body, BODY, m)) + 24.;
    let h = 20. + head_h + count(body.len()) * 20.;
    *y += 8.;
    scene.items.push(frame_rect(
        &Box {
            x: 8.,
            y: *y,
            w,
            h,
            rows: Vec::new(),
        },
        Role::Surface,
    ));
    rows(scene, &heads, 20., *y + 10., SMALL);
    rows(scene, body, 20., *y + 10. + head_h, BODY);
    *y += h;
    w
}
fn edge(scene: &mut Scene, s: &Box, t: &Box, same: bool) {
    let (sx, sy, tx, ty, dx, dy) = endpoints(s, t, same);
    let end_x = tx - dx * 7.;
    let end_y = ty - dy * 7.;
    let segs = if same {
        vec![Seg::Move(pt(sx, sy)), Seg::Line(pt(end_x, end_y))]
    } else {
        let mid = sy.midpoint(end_y);
        vec![
            Seg::Move(pt(sx, sy)),
            Seg::Cubic(pt(sx, mid), pt(end_x, mid), pt(end_x, end_y)),
        ]
    };
    scene.items.push(Item::Path {
        segs,
        fill: None,
        stroke: Some(Stroke::solid(Role::Line, 1.)),
    });
    scene.items.push(Item::Path {
        segs: vec![
            Seg::Move(pt(tx, ty)),
            Seg::Line(pt(end_x - dy * 3.5, end_y + dx * 3.5)),
            Seg::Line(pt(end_x + dy * 3.5, end_y - dx * 3.5)),
            Seg::Close,
        ],
        fill: Some(Paint::solid(Role::Line)),
        stroke: None,
    });
}
fn endpoints(s: &Box, t: &Box, same: bool) -> (f64, f64, f64, f64, f64, f64) {
    if same {
        let forward = t.x >= s.x;
        return (
            if forward { s.x + s.w } else { s.x },
            s.y + s.h / 2.,
            if forward { t.x } else { t.x + t.w },
            t.y + t.h / 2.,
            if forward { 1. } else { -1. },
            0.,
        );
    }
    let down = t.y > s.y;
    let from = s.x.max(t.x);
    let to = (s.x + s.w).min(t.x + t.w);
    let (sx, tx) = if to - from >= 16. {
        (from.midpoint(to), from.midpoint(to))
    } else if t.x > s.x {
        (s.x + s.w - 24_f64.min(s.w / 4.), t.x + 24_f64.min(t.w / 4.))
    } else {
        (s.x + 24_f64.min(s.w / 4.), t.x + t.w - 24_f64.min(t.w / 4.))
    };
    (
        sx,
        if down { s.y + s.h } else { s.y },
        tx,
        if down { t.y } else { t.y + t.h },
        0.,
        if down { 1. } else { -1. },
    )
}

fn cards(d: &Diagram, scene: &mut Scene, y: &mut f64, measure: &dyn Measure) -> f64 {
    let mut cards_right: f64 = 0.;
    for note in &d.notes {
        let heading = heading(d, "Note", &note.frame);
        cards_right = cards_right.max(card(scene, &heading, &wrap(&note.text, 80), y, measure));
    }
    for spec in &d.specifications {
        let mut body = vec![format!("Given  {}", spec.given.join(", "))];
        if !spec.when.is_empty() {
            body.push(format!("When  {}", spec.when.join(", ")));
        }
        body.push(format!("Then  {}", spec.then.join(", ")));
        let body = body.iter().flat_map(|s| wrap(s, 80)).collect::<Vec<_>>();
        cards_right = cards_right.max(card(
            scene,
            &heading(d, "Given / When / Then", &spec.frame),
            &body,
            y,
            measure,
        ));
    }
    cards_right
}
