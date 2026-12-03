//! Desktop ownership and navigation for a Breakdown answer.

use std::sync::Arc;

use ev_live::timeline::TimelineWatch;
use ev_live::timeline::graph::{GraphFrame, GraphKey, GraphQuery, GraphSnapshot};

#[derive(Default)]
pub(crate) struct Breakdown {
    snapshot: Option<Arc<GraphSnapshot>>,
    seen: u64,
    query: Option<GraphQuery>,
    ticket: u64,
    refresh: bool,
    path: Vec<Crumb>,
    pub page: usize,
}

struct Crumb {
    index: usize,
    key: GraphKey,
    entry: Option<u32>,
    parent_page: usize,
}

pub(crate) fn row_id(key: &GraphKey, entry: Option<u32>) -> ev_ui::Id {
    entry.map_or_else(
        || ev_ui::Id::new(&key.label).with(key.kind.map_or(0, |kind| kind as u64 + 1)),
        |entry| ev_ui::Id::new("breakdown-turn").with(u64::from(entry)),
    )
}

impl Breakdown {
    pub fn stale(&self, watch: &TimelineWatch) -> bool {
        watch.graph_slot().generation() != self.seen
    }

    pub fn sync(&mut self, watch: &TimelineWatch, range: Option<(i64, i64)>, now: i64) {
        if self.query.is_none_or(|query| query.range != range) || self.refresh {
            let changed_range = self.query.is_none_or(|query| query.range != range);
            self.refresh = false;
            self.ticket += 1;
            self.query = Some(GraphQuery {
                ticket: self.ticket,
                range,
                as_of: now,
            });
            if changed_range {
                self.path.clear();
                self.page = 0;
            }
            watch.graph_slot().watch(true);
            watch.set_graph(self.query);
        }
        if self.stale(watch) {
            let (snapshot, seen) = watch.graph_slot().load_with_generation();
            if let Some(old) = self.snapshot.take() {
                watch.retire_graph(old);
            }
            self.seen = seen;
            if snapshot.query == self.query && snapshot.ownership_epoch == watch.ownership_epoch() {
                self.snapshot = Some(snapshot);
                if self.answer().is_some_and(|root| self.level(root).is_none()) {
                    self.path.clear();
                    self.page = 0;
                }
            } else {
                watch.retire_graph(snapshot);
            }
        }
    }

    pub fn stop(&mut self, watch: &TimelineWatch) {
        if self.query.take().is_some() {
            watch.graph_slot().watch(false);
            watch.set_graph(None);
        }
        if let Some(snapshot) = self.snapshot.take() {
            watch.retire_graph(snapshot);
        }
        self.seen = 0;
    }

    pub fn refresh(&mut self) {
        self.refresh = true;
    }

    pub fn answer(&self) -> Option<&GraphFrame> {
        let snap = self.snapshot.as_ref()?;
        (snap.ready && snap.query == self.query).then_some(())?;
        snap.frame.as_deref()
    }

    pub fn level<'a>(&self, mut frame: &'a GraphFrame) -> Option<&'a GraphFrame> {
        for crumb in &self.path {
            frame = frame.children.get(crumb.index)?;
            if frame.key != crumb.key || frame.turn.as_ref().map(|t| t.entry) != crumb.entry {
                return None;
            }
        }
        Some(frame)
    }

    pub fn list_id(&self) -> ev_ui::Id {
        self.path
            .iter()
            .fold(ev_ui::Id::new("breakdown-list"), |scope, crumb| {
                ev_ui::Id::within(scope, row_id(&crumb.key, crumb.entry))
            })
    }

    pub fn at_root(&self) -> bool {
        self.path.is_empty()
    }

    pub fn enter(&mut self, index: usize) {
        let Some(child) = self
            .answer()
            .and_then(|root| self.level(root))
            .and_then(|p| p.children.get(index))
        else {
            return;
        };
        self.path.push(Crumb {
            index,
            key: child.key.clone(),
            entry: child.turn.as_ref().map(|t| t.entry),
            parent_page: self.page,
        });
        self.page = 0;
    }

    pub fn up(&mut self) {
        if let Some(crumb) = self.path.pop() {
            self.page = crumb.parent_page;
        }
    }
}
