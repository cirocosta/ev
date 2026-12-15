//! bounded readback only after a notification wait has already failed.

use ev_draw::geom::Point;
use ev_ui::surface::{Row, SurfaceHit};

use super::Rig;

fn child_approval(snap: &ev_live::SessionSnap) -> Option<ev_live::RowId> {
    snap.rows.iter().find_map(|row| {
        (Some(row.id) != snap.approval_row && matches!(&*row.body, ev_live::RowBody::Approval(_)))
            .then_some(row.id)
    })
}

pub fn report(rig: &mut Rig, drawn: u32) {
    eprintln!(
        "wait failure: pump_frames={drawn} cap=400 requested_frame={:?} pool_queued={} cause={:?}",
        rig.script
            .window(rig.window)
            .map(ev_host::ScriptWindow::frame_requested),
        rig.pool.queued(),
        rig.script.handler().stats().cause,
    );
    let timers = rig.script.host().timers();
    eprintln!(
        "wait failure: clock_running is private; timer_count={} first_timers={:?}",
        timers.len(),
        &timers[..timers.len().min(16)],
    );
    for node in rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|n| n.role() == ev_ui::Role::List)
        .take(8)
    {
        eprintln!(
            "wait failure: List id={:?} rect={:?}",
            node.id(),
            node.rect()
        );
    }
    let requests = rig.desk().hub().requests();
    let (requests, request_generation) = requests.load_with_generation();
    let Some(feed) = rig.desk().feed() else {
        eprintln!("wait failure: no active feed; request_generation={request_generation}");
        return;
    };
    let (source, source_generation) = feed.slot().load_with_generation();
    let snap = feed.snapshot();
    let target = snap.approval_row.map(|id| id.0);
    eprintln!(
        "wait failure: source_generation={source_generation} source_snap_generation={} seen_generation={} shown_snap_generation={} source_seq={} shown_seq={} source_reset={} shown_reset={} request_generation={request_generation} outcomes={} deciding={} error_prefix={:?}",
        source.generation,
        feed.seen(),
        snap.generation,
        source.seq,
        snap.seq,
        source.reset_epoch,
        snap.reset_epoch,
        requests.session(feed.key()).map_or(0, |s| s.outcomes.len()),
        feed.composer.is_deciding(),
        feed.composer
            .error()
            .map(|e| e.chars().take(240).collect::<String>()),
    );
    eprintln!(
        "wait failure: shown_target={target:?} source_target={:?}",
        source.approval_row
    );
    eprintln!(
        "wait failure: child approval source={:?} adopted={:?}",
        child_approval(&source),
        child_approval(snap),
    );
    let view = feed.view();
    let surface = view.surface();
    eprintln!(
        "wait failure: viewport={:?} layout={:?}",
        surface.shown_viewport(),
        view.layout()
    );
    if let Some(id) = target {
        let index = surface.row_index(id);
        eprintln!(
            "wait failure: target id={id} index={index:?} indexed_rev={:?} content_top={:?} current_rect={:?}",
            index.and_then(|at| surface.row_at(at)).map(|row| row.rev()),
            surface.row_content_top(id),
            surface.row_rect(id),
        );
    }
    // Held.rev is private: report its equality to the indexed revision via
    // the existing freshness query, without changing the surface API.
    for row in surface.shown_rows().take(64) {
        let current = surface.row_at(row.index);
        let hit = SurfaceHit {
            index: row.index,
            id: row.id,
            present: true,
            hit: None,
            local: Point::new(0.0, 0.0),
        };
        eprintln!(
            "wait failure: shown id={} index={} indexed_id={:?} indexed_rev={:?} held_rev_current={} content_top={:?} rect={:?} chunk_fore={:?}",
            row.id,
            row.index,
            current.as_ref().map(Row::id),
            current.as_ref().map(Row::rev),
            surface.hit_is_current(&hit),
            surface.row_content_top(row.id),
            row.rect,
            row.chunk
                .map(|chunk| chunk.fore_ranges().collect::<Vec<_>>()),
        );
    }
}
