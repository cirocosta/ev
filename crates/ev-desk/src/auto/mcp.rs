//! synthetic MCP approval poses retain all four targets and send no commands.

use crate::app::Desk;
use ev_live::RowBody;
use std::sync::Arc;

pub(super) fn pose(desk: &mut Desk) {
    if let Some(feed) = desk.feed() {
        let turns: Vec<_> = feed
            .snapshot()
            .rows
            .iter()
            .enumerate()
            .filter_map(|(at, r)| matches!(&*r.body, RowBody::Turn(_)).then_some(at))
            .collect();
        for at in turns {
            if feed.fold_open(at) == Some(false) {
                feed.toggle(at);
            }
        }
    }
    super::waits::align(desk);
}

pub(super) fn ready(desk: &mut Desk) -> bool {
    desk.feed().is_some_and(|f| {
        f.snapshot()
            .approval
            .as_ref()
            .is_some_and(|a| a.id == "mcp-search")
            && !f.composer.is_deciding()
            && f.composer.error().is_none()
            && f.view()
                .layout()
                .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    })
}

pub(super) fn check(desk: &mut Desk) -> Result<(), String> {
    let feed = desk.feed().ok_or("MCP pose has no feed")?;
    let targets: Vec<_> = feed
        .snapshot()
        .rows
        .iter()
        .filter_map(|r| {
            if let RowBody::Approval(a) = &*r.body {
                Some((r.id.0, Arc::clone(&a.tool), a.decision))
            } else {
                None
            }
        })
        .collect();
    if targets.len() != 4 {
        return Err(format!(
            "expected four MCP approval rows, got {}",
            targets.len()
        ));
    }
    if feed.composer.is_deciding() {
        return Err("MCP capture sent a decision".into());
    }
    let surface = feed.view().surface();
    let view = surface.shown_viewport();
    let mut seen = 0;
    for (id, label, state) in targets {
        let row = surface
            .shown_rows()
            .find(|r| r.id == id)
            .ok_or("MCP target not visible")?;
        let chunk = row.chunk.ok_or("MCP target not prepared")?;
        if row.rect.y < view.y - 0.5 || row.rect.y + row.rect.h > view.y + view.h + 0.5 {
            return Err(format!("MCP row {id} clipped: {:?} in {view:?}", row.rect));
        }
        for text in chunk.texts() {
            if text.origin.x < 0.0
                || text.origin.y < 0.0
                || text.origin.x + text.lines.size.w > chunk.size().w + 0.5
                || text.origin.y + text.lines.size.h > chunk.size().h + 0.5
            {
                return Err(format!("MCP row {id} text exceeds prepared bounds"));
            }
        }
        eprintln!(
            "MCP row {id} geometry: rect={:?}, chunk={:?}, label={:?}, state={:?}",
            row.rect,
            chunk.size(),
            label,
            state
        );
        seen += 1;
    }
    eprintln!("MCP pose geometry: {seen} complete rows in {view:?}; no requests");
    Ok(())
}
