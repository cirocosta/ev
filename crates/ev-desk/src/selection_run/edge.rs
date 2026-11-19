//! The native held drag starts mid-feed and ends at the fixed top boundary.

use std::time::Duration;

use ev_draw::geom::{Point, Rect};
use ev_ui::Ui;
use ev_ui::selection_measure::{Draw, Report, Source};
use ev_ui::surface::Row as _;

use crate::feed::paint::text::append_selected;

use super::{FeedSurface, Frame, Gesture, Target, fail, metrics};

pub(super) const HOLD: Duration = Duration::from_secs(2);

pub(super) fn position_delta(height: f32) -> f32 {
    height * 0.25
}

pub(super) fn target(
    surface: &FeedSurface,
    clip: Rect,
    last: usize,
    press: Point,
    end: usize,
) -> Option<(Gesture, String)> {
    let cutoff = clip.y + position_delta(clip.h);
    if press.y < cutoff + 16.0 {
        return None;
    }
    // Capture both endpoints while the entire reference range is available
    // at the top. The held pointer will approach its first caret from the
    // left; the press stays visible after placing that caret offscreen.
    let outside = Point::new(clip.x + 1.0, clip.y - 8.0);
    let mut expected = String::new();
    let mut previous = None;
    let mut found_start = false;
    let end = u32::try_from(end).ok()?;
    for shown in surface.shown_rows().take_while(|row| row.index <= last) {
        let chunk = shown.chunk?;
        if !found_start {
            let first = chunk.texts().iter().find_map(|text| {
                text.selection_start?;
                text.lines.lines.iter().find_map(|line| {
                    let bounds = Rect::new(
                        shown.rect.x + text.origin.x + line.left,
                        shown.rect.y + text.origin.y + line.top,
                        line.width.max(1.0),
                        line.height,
                    );
                    (!bounds.intersect(clip).is_empty()).then_some((text, line, bounds))
                })
            });
            let Some((text, line, bounds)) = first else {
                continue;
            };
            if shown.index == last
                || bounds.x <= outside.x
                || bounds.y + bounds.h >= cutoff
                || text.selection_start != Some(0)
                || line.bytes.start != 0
                || !text.shaped.source()?.is_ascii()
            {
                return None;
            }
            found_start = true;
        }
        let row = surface.row_at(shown.index)?;
        if row.row_id() != shown.id {
            return None;
        }
        // Only the endpoints use the glyph geometry. Intermediate text
        // copies from the row model, including a retained display chunk
        // whose label or surroundings changed before it prepared again.
        let conditional = shown.prepared_revision == Some(row.rev()) && chunk.conditional_copy();
        let before = expected.len();
        let to = if shown.index == last { end } else { u32::MAX };
        if append_selected(
            &row,
            previous.as_ref(),
            0..to,
            conditional,
            false,
            &mut expected,
        ) {
            previous = Some(row);
        } else {
            expected.truncate(before);
        }
    }
    (!expected.is_empty()).then_some((Gesture::Edge { press, outside }, expected))
}

pub(super) fn place_press(target: &mut Target, surface: &FeedSurface, ui: &Ui<'_>) -> bool {
    let Gesture::Edge { press, .. } = &mut target.gesture else {
        return false;
    };
    let Some(row) = surface
        .shown_rows()
        .find(|row| row.id == target.row && row.prepared_revision == Some(target.rev))
    else {
        return false;
    };
    let shift = target.rect.y - row.rect.y;
    let at = Point::new(press.x, press.y - shift);
    let Some(clipped) = ui
        .geometry()
        .get(target.feed)
        .map(|node| node.rect().intersect(node.clip()))
    else {
        return false;
    };
    if shift <= 1.0
        || !clipped.contains(at)
        || ui.geometry().hit(at).map(|node| node.id()) != Some(target.feed)
    {
        return false;
    }
    *press = at;
    true
}

pub(super) fn scroll_report(active: &[&Frame]) {
    let (first, last) = (active[0], active[active.len() - 1]);
    let moving: Vec<_> = active
        .windows(2)
        .filter(|pair| pair[1].left_scroll < pair[0].left_scroll - 0.01)
        .collect();
    if first.left_scroll <= 1.0 || last.left_scroll > 0.01 || moving.len() < 2 {
        fail("stationary drag did not show multiple scroll steps to the top");
    }
    println!(
        "edge scroll start={:.2}pt end={:.2}pt moving frames={}",
        first.left_scroll,
        last.left_scroll,
        moving.len()
    );
    metrics(
        "host frame gap while scrolling (ns)",
        moving
            .iter()
            .map(|pair| (pair[1].start - pair[0].start).as_nanos()),
    );
}

pub(super) fn display_report(trace: &Report, first: &[&Draw]) {
    let outside = trace.applied[1].at.expect("outside move timestamp");
    let release = trace.applied[2].at.expect("release timestamp");
    let shown: Vec<_> = first
        .iter()
        .filter_map(|draw| {
            let highlight = draw.highlight?;
            match highlight.source {
                Source::Edge(_) => Some((highlight.applied?, draw.presented?)),
                Source::Pointer(_) => None,
            }
        })
        .collect();
    if shown.len() < 2
        || shown
            .iter()
            .any(|(applied, _)| *applied < outside || *applied >= release)
    {
        fail("expected multiple distinct edge extents applied during the stationary hold");
    }
    println!("edge extents first reported={}", shown.len());
    let begin = shown[0].1;
    let end = shown[shown.len() - 1].1;
    let mut times: Vec<_> = trace
        .draws
        .iter()
        .filter_map(|draw| draw.presented)
        .filter(|at| (begin..=end).contains(at))
        .collect();
    times.sort_unstable();
    metrics(
        "drawable display gap while showing new edge extents (ns)",
        times.windows(2).map(|pair| (pair[1] - pair[0]).as_nanos()),
    );
}
