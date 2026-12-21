//! Rename one project in a settled sidebar, with one member or many.
//! Each sample is the synchronous catalog adoption before layout.

use std::{sync::Arc, time::Duration};

use ev_draw::{
    arena::{Arena, HeapBlocks},
    atlas::Atlas,
    geom::{Rect, Scale},
    text::{FixedShaper, ShapeCache, Shaper},
};
use ev_gauge::Run;
use ev_host::{Appearance, Waker};
use ev_live::{Config, Directory, Hub, SessionKey, SessionStatus, Summary, Wakes};
use ev_ui::{
    Context,
    surface::{Anchor, Pool, Row},
};

use crate::{
    sidebar::{Sidebar, row_id},
    staged::Staged,
    theme::Styles,
};

pub(super) mod snapshot;

const MACHINE: &str = "local";
const NOW_MS: i64 = 1_800_000_000_000;
const PROJECTS: u16 = 64;
const LABELS: [&str; 2] = ["Atlas", "Cedar"];

type Catalog = Arc<[(Arc<str>, Arc<str>)]>;

fn catalog(renamed: &str) -> Catalog {
    (0..PROJECTS)
        .map(|id| {
            let name = if id == 0 {
                renamed.into()
            } else {
                Arc::from(format!("Project {id:02}"))
            };
            (Arc::from(format!("p{id:02}")), name)
        })
        .collect()
}

fn context() -> Context {
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    let atlas = Atlas::default();
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
    let pool = Arc::new(Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    Context {
        shaper,
        shapes: Arc::new(ShapeCache::new(1 << 20)),
        atlas,
        arena,
        pool,
        scale: 1.0,
        waker: Waker::new(Arc::default(), Arc::new(|| {})),
        appearance: Appearance::Dark,
    }
}

// the row shows no project: what proves a rename arrived is a row prepared
// at its current revision whose facts name the new project
fn settle_label(sidebar: &mut Sidebar, pool: &Pool, id: u64, label: &str) {
    let view = Rect::new(0.0, 0.0, 320.0, 720.0);
    let expected = format!(", {MACHINE}, {label}, ");
    let mut facts = String::new();
    for _ in 0..16 {
        let surface = sidebar.view().surface_mut();
        let layout = surface.layout(view, Scale(1.0), Duration::ZERO);
        let shown = surface
            .shown_rows()
            .find(|row| row.id == id)
            .map(|row| (row.index, row.prepared_revision));
        if !layout.needs_frame
            && layout.placeholders == 0
            && let Some((index, prepared)) = shown
            && let Some(row) = sidebar.row(index)
        {
            row.label(&mut facts);
            if prepared == Some(Row::rev(&row)) && facts.contains(&expected) {
                return;
            }
        }
        pool.run_pending(128);
    }
    panic!("sidebar did not present {expected:?}");
}

fn listing<const DENSE: bool>(rows: u32, names: &Catalog, title: &str) -> Vec<Summary> {
    (0..rows)
        .map(|index| {
            let project = if index == 0 || DENSE && index % 2 == 0 {
                0
            } else {
                (1 + index % u32::from(PROJECTS - 1)) as usize
            };
            Summary {
                key: SessionKey::new(MACHINE, &format!("session-{index:05}")),
                title: format!("{title} {index:05}").into(),
                status: SessionStatus::Idle,
                updated_ms: NOW_MS - i64::from(index),
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: None,
                project: Some(Arc::clone(&names[project].0)),
                extra: None,
            }
        })
        .collect()
}

pub(super) fn run<const ROWS: u32, const DENSE: bool>(run: &mut Run) {
    let cx = context();
    let mut sidebar = Sidebar::new(&cx, Styles::new(&*cx.shaper), NOW_MS);
    let catalogs = LABELS.map(catalog);
    let listing = listing::<DENSE>(ROWS, &catalogs[0], "Review sample");
    let hub = Hub::new(
        Arc::new(Staged::new(
            Vec::new(),
            std::collections::HashMap::default(),
        )),
        Wakes::new(|| {}),
        Config::default(),
    );
    let mut directory = Directory::new();
    directory.relist(&Arc::from(MACHINE), &listing);
    let snapshot = directory.snapshot();
    sidebar.apply(Arc::clone(&snapshot), snapshot.generation, &hub);
    sidebar.set_project_names(Arc::clone(&catalogs[0]));
    assert_eq!(sidebar.len(), ROWS as usize);
    assert_eq!(
        sidebar.key_at(0).as_ref(),
        Some(&listing[0].key),
        "the renamed project owns the leading visible row"
    );
    let id = row_id(&listing[0].key);
    let anchor = Anchor::Row { id, offset: 0.0 };
    sidebar.view().surface_mut().scroll_to(anchor);
    settle_label(&mut sidebar, &cx.pool, id, LABELS[0]);

    for index in (0..41).map(|sample| (sample + 1) % 2) {
        let names = Arc::clone(&catalogs[index]);
        run.sample(|| sidebar.set_project_names(names));
        settle_label(&mut sidebar, &cx.pool, id, LABELS[index]);
        assert_eq!(sidebar.view().surface().anchor(), anchor);
    }
    run.note("installed_rows", f64::from(ROWS));
    run.note("catalog_entries", f64::from(PROJECTS));
    run.note(
        "affected_rows",
        if DENSE { f64::from(ROWS / 2) } else { 1.0 },
    );
    hub.shutdown();
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn rename_refreshes_a_prepared_row_outside_the_view() {
        check_offscreen_rename(false);
    }

    #[test]
    fn rename_reconciles_deferred_revisions() {
        check_offscreen_rename(true);
    }

    fn check_offscreen_rename(retime: bool) {
        let cx = context();
        let mut sidebar = Sidebar::new(&cx, Styles::new(&*cx.shaper), NOW_MS);
        let catalogs = LABELS.map(catalog);
        let mut listing = listing::<false>(256, &catalogs[0], "Review sample");
        let first = row_id(&listing[0].key);
        listing[0].project = None;
        listing[200].project = Some(Arc::clone(&catalogs[0][0].0));
        listing[201].project = Some(Arc::clone(&catalogs[0][0].0));
        let far = row_id(&listing[201].key);
        let unrelated = row_id(&listing[202].key);
        let hub = Hub::new(
            Arc::new(Staged::new(
                Vec::new(),
                std::collections::HashMap::default(),
            )),
            Wakes::new(|| {}),
            Config::default(),
        );
        let mut directory = Directory::new();
        directory.relist(&Arc::from(MACHINE), &listing);
        let snapshot = directory.snapshot();
        sidebar.apply(Arc::clone(&snapshot), snapshot.generation, &hub);
        sidebar.set_project_names(Arc::clone(&catalogs[0]));
        let far_anchor = Anchor::Row {
            id: far,
            offset: 0.0,
        };
        sidebar.view().surface_mut().scroll_to(far_anchor);
        settle_label(&mut sidebar, &cx.pool, far, LABELS[0]);
        let first_anchor = Anchor::Row {
            id: first,
            offset: 0.0,
        };
        sidebar.view().surface_mut().scroll_to(first_anchor);
        sidebar.view().surface_mut().layout(
            Rect::new(0.0, 0.0, 320.0, 720.0),
            Scale(1.0),
            Duration::ZERO,
        );
        assert!(
            !sidebar
                .view()
                .surface()
                .shown_rows()
                .any(|row| row.id == far)
        );
        if retime {
            sidebar.retime(NOW_MS + 60_000);
        }
        sidebar.set_project_names(Arc::clone(&catalogs[1]));
        assert_eq!(sidebar.view().surface().anchor(), first_anchor);
        sidebar.view().surface_mut().scroll_to(far_anchor);
        settle_label(&mut sidebar, &cx.pool, far, LABELS[1]);
        let (index, prepared) = sidebar
            .view()
            .surface()
            .shown_rows()
            .find(|row| row.id == unrelated)
            .map(|row| (row.index, row.prepared_revision))
            .expect("unrelated row is visible below the far row");
        assert_eq!(prepared, sidebar.row(index).map(|row| row.rev()));
        hub.shutdown();
    }
}
