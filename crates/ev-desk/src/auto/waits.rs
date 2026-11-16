//! synthetic wait poses use actual request acceptance and prepared row context.

use crate::app::Desk;
use ev_live::RowBody;
use ev_live::row::QuestionState;

pub(super) fn pose(desk: &mut Desk, questions: bool) {
    if let Some(feed) = desk.feed() {
        let open: Vec<_> = feed.snapshot().rows.iter().enumerate().filter_map(|(at, row)| {
            let wanted = matches!(&*row.body, RowBody::Turn(_))
                || (questions && matches!(&*row.body, RowBody::Question(q)
                    if q.state == QuestionState::Answered || (q.state == QuestionState::Withdrawn && !q.reason.is_empty())));
            wanted.then_some(at)
        }).collect();
        for at in open {
            if feed.fold_open(at) == Some(false) {
                feed.toggle(at);
            }
        }
    }
    align(desk);
    if !questions {
        desk.decide(true);
    }
}

pub(super) fn align(desk: &mut Desk) {
    if let Some(feed) = desk.feed() {
        let first = feed
            .snapshot()
            .rows
            .iter()
            .find(|r| matches!(&*r.body, RowBody::Turn(_)))
            .map(|r| r.id.0);
        if let Some(id) = first {
            struct Frames;
            impl ev_ui::FrameRequest for Frames {
                fn request_frame(&mut self) {}
            }
            feed.jump_to_row(id, &mut Frames);
            feed.view()
                .surface_mut()
                .scroll_to(ev_ui::surface::Anchor::Row { id, offset: 0.0 });
        }
    }
}

pub(super) fn ready(desk: &mut Desk, questions: bool) -> bool {
    desk.feed().is_some_and(|feed| {
        (questions
            || (feed.composer.decision_waits_for_journal() && feed.composer.error().is_none()))
            && feed
                .view()
                .layout()
                .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    })
}

pub(super) fn check(desk: &mut Desk, questions: bool) -> Result<(), String> {
    let feed = desk.feed().ok_or("wait pose has no feed")?;
    let targets: Vec<_> = feed
        .snapshot()
        .rows
        .iter()
        .filter(|r| {
            if questions {
                matches!(&*r.body, RowBody::Question(_))
            } else {
                matches!(&*r.body, RowBody::Approval(_))
            }
        })
        .map(|r| r.id.0)
        .collect();
    let expected = if questions { 4 } else { 5 };
    if targets.len() != expected {
        return Err(format!(
            "expected {expected} wait rows, got {}",
            targets.len()
        ));
    }
    if !questions && !feed.composer.decision_waits_for_journal() {
        return Err("approval was not accepted into journal wait".into());
    }
    let surface = feed.view().surface();
    let view = surface.shown_viewport();
    let mut seen = 0;
    for row in surface.shown_rows().filter(|row| targets.contains(&row.id)) {
        let chunk = row.chunk.ok_or("wait row has no prepared chunk")?;
        if row.rect.y < view.y - 0.5 || row.rect.y + row.rect.h > view.y + view.h + 0.5 {
            return Err(format!(
                "wait row {} is clipped vertically: {:?} in {:?}",
                row.id, row.rect, view
            ));
        }
        for text in chunk.texts() {
            if text.origin.x < 0.0
                || text.origin.y < 0.0
                || text.origin.x + text.lines.size.w > chunk.size().w + 0.5
                || text.origin.y + text.lines.size.h > chunk.size().h + 0.5
            {
                return Err(format!(
                    "wait row {} text exceeds its prepared bounds",
                    row.id
                ));
            }
        }
        eprintln!(
            "wait row {} geometry: rect={:?}, chunk={:?}, texts={}",
            row.id,
            row.rect,
            chunk.size(),
            chunk.texts().len()
        );
        seen += 1;
    }
    if seen != expected {
        return Err(format!("only {seen}/{expected} wait rows are visible"));
    }
    eprintln!("wait pose geometry: {seen} complete rows in {view:?}; questions={questions}");
    Ok(())
}
