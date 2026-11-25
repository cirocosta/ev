//! A names-only filter publication and the later sidebar handoff.

use std::sync::Arc;

use ev_gauge::Run;
use ev_live::{Config, Directory, DirectorySnap, Filter, Hub, Summary, Wakes};
use ev_ui::surface::{Anchor, Change, Pool};

use crate::{
    chrome::side::{Filters, same_selection},
    sidebar::{Sidebar, SidebarList, diff, row_id},
    staged::Staged,
    theme::Styles,
};

use super::{Catalog, LABELS, MACHINE, NOW_MS, PROJECTS, catalog, context, listing, settle_label};

const ROWS: u32 = 10_000;
const SAMPLES: usize = 41;
const CHILD: usize = 1;
const PROJECT_MATCH: usize = 2;

#[derive(Clone, Copy)]
pub(in crate::perf) enum Query {
    Empty,
    Stable,
    DropsMatch,
}

impl Query {
    fn words(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Stable => "Review",
            Self::DropsMatch => "Review Atlas",
        }
    }

    fn hides_parent(self) -> bool {
        !matches!(self, Self::Empty)
    }

    fn drops_match(self) -> bool {
        matches!(self, Self::DropsMatch)
    }
}

#[derive(Clone, Copy)]
pub(in crate::perf) enum Stage {
    Directory,
    Sidebar,
}

fn publish(directory: &mut Directory, filter: Filter) -> Arc<DirectorySnap> {
    directory.set_filter(filter);
    directory.snapshot()
}

fn assert_counts(snapshot: &DirectorySnap, query: Query, renamed: bool) {
    let expected =
        ROWS - u32::from(query.hides_parent()) - u32::from(renamed && query.drops_match());
    assert_eq!(snapshot.total, ROWS);
    assert_eq!(snapshot.matched, expected);
    assert_eq!(snapshot.shown.len(), expected as usize);
}

fn note_changes(
    run: &mut Run,
    before: &DirectorySnap,
    after: &DirectorySnap,
    query: Query,
    listing: &[Summary],
) {
    let first = usize::from(query.hides_parent());
    let child = CHILD - first;
    for snapshot in [before, after] {
        let shown = snapshot.shown.get(child).expect("retained child row");
        assert_eq!(shown.session().expect("session").key, listing[CHILD].key);
        assert_eq!(shown.project.as_deref(), listing[0].project.as_deref());
    }
    assert!(
        before
            .shown
            .iter()
            .zip(listing.iter().skip(first))
            .all(|(row, expected)| {
                row.session()
                    .is_some_and(|summary| summary.key == expected.key)
            })
    );
    let expected = listing
        .iter()
        .enumerate()
        .skip(first)
        .filter(|(index, _)| !query.drops_match() || *index != PROJECT_MATCH);
    assert!(
        after
            .shown
            .iter()
            .zip(expected)
            .all(|(row, (_, expected))| {
                row.session()
                    .is_some_and(|summary| summary.key == expected.key)
            })
    );

    // This is the same range calculation Sidebar::apply uses under the
    // fixed clock, single machine and unchanged search selection.
    let list = |snap: &DirectorySnap| {
        SidebarList::new(snap.shown.clone(), NOW_MS, false).with_searching(query.hides_parent())
    };
    let mut changes = Vec::new();
    diff(&list(before), &list(after), &mut changes);
    let mut cursors = (0, 0);
    let mut old_rows = 0;
    let mut new_rows = 0;
    for Change { old, new } in &changes {
        assert!(cursors.0 <= old.start && old.start <= old.end && old.end <= before.shown.len());
        assert!(cursors.1 <= new.start && new.start <= new.end && new.end <= after.shown.len());
        assert_eq!(old.start - cursors.0, new.start - cursors.1);
        cursors = (old.end, new.end);
        old_rows += old.len();
        new_rows += new.len();
    }
    assert_eq!(
        before.shown.len() - cursors.0,
        after.shown.len() - cursors.1
    );
    if query.drops_match() {
        assert!(
            changes
                .iter()
                .any(|change| change.old.contains(&(PROJECT_MATCH - first)))
        );
    }
    run.note("directory_rows", f64::from(ROWS));
    run.note("catalog_entries", f64::from(PROJECTS));
    run.note("old_shown", f64::from(before.matched));
    run.note("new_shown", f64::from(after.matched));
    run.note("ranges", changes.len() as f64);
    run.note("old_rows_in_ranges", old_rows as f64);
    run.note("new_rows_in_ranges", new_rows as f64);
    if let (Some(first), Some(last)) = (changes.first(), changes.last()) {
        run.note("old_first_start", first.old.start as f64);
        run.note("old_last_end", last.old.end as f64);
        run.note("new_first_start", first.new.start as f64);
        run.note("new_last_end", last.new.end as f64);
    }
}

fn reenter(
    sidebar: &mut Sidebar,
    pool: &Pool,
    last: &Summary,
    names: &Catalog,
    child: u64,
    anchor: Anchor,
) {
    let far = row_id(&last.key);
    let name = names
        .iter()
        .find(|(id, _)| Some(&**id) == last.project.as_deref())
        .expect("last row's project")
        .1
        .as_ref();
    sidebar.view().surface_mut().scroll_to(Anchor::Row {
        id: far,
        offset: 0.0,
    });
    settle_label(sidebar, pool, far, name);
    assert!(
        sidebar
            .view()
            .surface()
            .shown_rows()
            .all(|row| row.id != child)
    );
    sidebar.view().surface_mut().scroll_to(anchor);
    settle_label(sidebar, pool, child, LABELS[1]);
}

pub(in crate::perf) fn run(run: &mut Run, query: Query, stage: Stage) {
    let cx = context();
    let catalogs = LABELS.map(catalog);
    let mut listing = listing::<false>(ROWS, &catalogs[0], "Review Atlas");
    listing[0].title = "Hidden parent".into();
    listing[CHILD].parent = Some(listing[0].key.clone());
    listing[CHILD].project = None;
    listing[PROJECT_MATCH].title = "Review project-only match".into();
    listing[PROJECT_MATCH].project = Some(Arc::clone(&catalogs[0][0].0));

    let mut filter = Filters::default();
    filter.field.set_text(query.words());
    let filters = catalogs.each_ref().map(|names| {
        filter.names = Arc::clone(names);
        filter.filter()
    });
    // A rename is not a new selection. In Desk, a held list may defer
    // adopting this snapshot. This case measures the handoff after release.
    assert!(same_selection(&filters[0], &filters[1]));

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
    let mut sidebar = Sidebar::new(&cx, Styles::new(&*cx.shaper), NOW_MS);
    let child = row_id(&listing[CHILD].key);
    let project_match = row_id(&listing[PROJECT_MATCH].key);
    let shows_match = |sidebar: &mut Sidebar| {
        sidebar
            .view()
            .surface()
            .shown_rows()
            .any(|row| row.id == project_match)
    };
    let top = row_id(&listing[usize::from(query.hides_parent())].key);
    let anchor = Anchor::Row {
        id: top,
        offset: 0.0,
    };

    // Sample the same removal direction each time and leave the reverse
    // publication, synchronous relabel and all layout outside the timers.
    for sample in 0..SAMPLES {
        let before = publish(&mut directory, filters[0].clone());
        assert_counts(&before, query, false);
        sidebar.apply(Arc::clone(&before), before.generation, &hub);
        sidebar.set_project_names(Arc::clone(&catalogs[0]));
        settle_label(&mut sidebar, &cx.pool, child, LABELS[0]);
        sidebar.set_project_names(Arc::clone(&catalogs[1]));
        settle_label(&mut sidebar, &cx.pool, child, LABELS[1]);
        assert!(shows_match(&mut sidebar));

        let filter = filters[1].clone();
        let after = match stage {
            Stage::Directory => run.sample(|| publish(&mut directory, filter)),
            Stage::Sidebar => publish(&mut directory, filter),
        };
        assert_counts(&after, query, true);
        let next = Arc::clone(&after);
        match stage {
            Stage::Directory => sidebar.apply(next, after.generation, &hub),
            Stage::Sidebar => run.sample(|| sidebar.apply(next, after.generation, &hub)),
        }
        assert_eq!(sidebar.seen(), after.generation);
        assert_eq!(sidebar.len(), after.shown.len());
        settle_label(&mut sidebar, &cx.pool, child, LABELS[1]);
        assert_eq!(sidebar.view().surface().anchor(), anchor);
        assert_eq!(shows_match(&mut sidebar), !query.drops_match());

        if sample == 0 {
            note_changes(run, &before, &after, query, &listing);
            reenter(
                &mut sidebar,
                &cx.pool,
                listing.last().expect("tail"),
                &catalogs[1],
                child,
                anchor,
            );
        }
    }
    hub.shutdown();
}
