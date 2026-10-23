// rows are bounded to 500; scene coordinates intentionally narrow to f32.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
use super::{Diagram, Task, calendar};
use crate::{Anchor, Font, Item, Measure, Paint, Point, Role, Scene, Seg, Stroke, Weight};
const FONT: Font = Font::sans(12., Weight::Regular);
pub fn draw(d: &Diagram, measure: &dyn Measure) -> Scene {
    let label_width = d
        .tasks
        .iter()
        .map(|t| {
            measure
                .width(&t.label, FONT)
                .max(measure.width(&t.section, FONT))
        })
        .fold(120., f32::max);
    let left = label_width + 40.;
    let chart = 800.;
    let (rows, sections) = row_counts(d);
    let height = 100. + (rows + sections) as f32 * 32.;
    let mut s = Scene {
        width: left + chart + 100.,
        height,
        items: Vec::new(),
    };
    text(
        &mut s,
        20.,
        20.,
        &d.title,
        Font::sans(16., Weight::Semibold),
    );
    let x =
        |t: i64| left + ((t - d.start) as f64 / (d.end - d.start) as f64 * f64::from(chart)) as f32;
    draw_axis(&mut s, d, measure, &x, height);
    draw_rows(&mut s, d, &x, height);
    for item in &s.items {
        if let Item::Text { x, text, font, .. } = item {
            s.width = s.width.max(x + measure.width(text, *font) + 20.);
        }
    }
    s
}
fn row_counts(d: &Diagram) -> (usize, usize) {
    let mut rows = 0;
    let mut sections = 0;
    let mut section = "";
    for task in d.tasks.iter().filter(|t| !t.vertical) {
        rows += 1;
        if task.section != section {
            section = &task.section;
            sections += usize::from(!section.is_empty());
        }
    }
    (rows, sections)
}
fn draw_axis(
    s: &mut Scene,
    d: &Diagram,
    measure: &dyn Measure,
    x: &impl Fn(i64) -> f32,
    height: f32,
) {
    let axis_y = if d.top_axis { 50. } else { height - 24. };
    for t in &d.ticks {
        line(s, x(*t), 62., x(*t), height - 42., Role::Border);
        let label = calendar::axis(*t, &d.axis_format);
        let width = measure.width(&label, FONT);
        text(s, (x(*t) - width / 2.).max(4.), axis_y, &label, FONT);
        s.width = s.width.max(x(*t) + width / 2. + 20.);
    }
    if let Some(marker) = d.marker {
        line(s, x(marker), 62., x(marker), height - 42., Role::Critical);
    }
}
fn draw_rows(s: &mut Scene, d: &Diagram, x: &impl Fn(i64) -> f32, height: f32) {
    let mut y = 78.;
    let mut section = "";
    for task in &d.tasks {
        if task.vertical {
            vertical(s, task, x(task.start), height);
            continue;
        }
        if task.section != section {
            section = &task.section;
            if !section.is_empty() {
                text(s, 20., y, section, Font::sans(12., Weight::Semibold));
                y += 32.;
            }
        }
        text(s, 20., y, &task.label, FONT);
        bar(s, task, x(task.start), x(task.end), y);
        y += 32.;
    }
}
fn role(t: &Task) -> Role {
    if t.critical {
        Role::Critical
    } else if t.done {
        Role::TaskDone
    } else if t.active {
        Role::TaskActive
    } else {
        Role::Task
    }
}
fn bar(s: &mut Scene, t: &Task, start: f32, end: f32, y: f32) {
    if t.milestone {
        let x = start.midpoint(end);
        s.items.push(Item::Path {
            segs: vec![
                Seg::Move(Point { x, y: y - 9. }),
                Seg::Line(Point { x: x + 9., y }),
                Seg::Line(Point { x, y: y + 9. }),
                Seg::Line(Point { x: x - 9., y }),
                Seg::Close,
            ],
            fill: Some(Paint::solid(role(t))),
            stroke: None,
        });
    } else {
        s.items.push(Item::Rect {
            x: start,
            y: y - 10.,
            w: (end - start).max(1.),
            h: 20.,
            radius: 3.,
            fill: Some(Paint::solid(role(t))),
            stroke: Some(Stroke::solid(Role::Border, 1.)),
        });
    }
}
fn vertical(s: &mut Scene, t: &Task, x: f32, height: f32) {
    line(s, x, 62., x, height - 42., role(t));
    text(s, x + 4., 46., &t.label, FONT);
}
fn line(s: &mut Scene, x: f32, y: f32, x2: f32, y2: f32, role: Role) {
    s.items.push(Item::Path {
        segs: vec![Seg::Move(Point { x, y }), Seg::Line(Point { x: x2, y: y2 })],
        fill: None,
        stroke: Some(Stroke::solid(role, 1.)),
    });
}
fn text(s: &mut Scene, x: f32, y: f32, label: &str, font: Font) {
    s.items.push(Item::Text {
        x,
        y,
        text: label.into(),
        font,
        role: Role::Text,
        anchor: Anchor::Start,
    });
}
