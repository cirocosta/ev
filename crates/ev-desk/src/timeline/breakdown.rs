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

impl Crumb {
    fn matches(&self, frame: &GraphFrame) -> bool {
        match self.entry {
            Some(entry) => frame.turn.as_ref().is_some_and(|turn| turn.entry == entry),
            None => frame.key == self.key,
        }
    }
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
                self.adopt(snapshot);
            } else {
                watch.retire_graph(snapshot);
            }
        }
    }

    fn adopt(&mut self, snapshot: Arc<GraphSnapshot>) {
        if snapshot.ready
            && let Some(root) = snapshot.frame.as_deref()
        {
            self.rebind(root);
        }
        self.snapshot = Some(snapshot);
    }

    fn rebind(&mut self, mut parent: &GraphFrame) {
        // ranking can move siblings; only search when adopting a new answer
        for (depth, crumb) in self.path.iter_mut().enumerate() {
            let siblings = &parent.children;
            if !siblings
                .get(crumb.index)
                .is_some_and(|row| crumb.matches(row))
            {
                let Some(index) = siblings.iter().position(|row| crumb.matches(row)) else {
                    self.page = crumb.parent_page;
                    self.path.truncate(depth);
                    return;
                };
                crumb.index = index;
            }
            parent = &siblings[crumb.index];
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
            if !crumb.matches(frame) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::RowId;
    use ev_live::timeline::{Kind, graph::TurnTiming};

    fn frame(label: &str, kind: Option<Kind>, children: Vec<GraphFrame>) -> GraphFrame {
        GraphFrame {
            key: GraphKey {
                kind,
                label: label.into(),
            },
            aggregate_ms: 0,
            inclusive_ms: 0,
            turn: None,
            children,
        }
    }

    fn turn(entry: u32, activity_ms: i64, children: Vec<GraphFrame>) -> GraphFrame {
        let mut turn = frame("same prompt", Some(Kind::Turn), children);
        turn.turn = Some(TurnTiming {
            entry,
            start: 0,
            end: activity_ms,
            covered_ms: activity_ms,
            activity_ms,
            target: Some(RowId(u64::from(entry))),
        });
        turn
    }

    fn publish(nav: &mut Breakdown, ready: bool, turns: Vec<GraphFrame>) {
        let mut snapshot = GraphSnapshot::default();
        snapshot.query = nav.query;
        snapshot.ready = ready;
        snapshot.frame = Some(Arc::new(frame("root", None, turns)));
        nav.adopt(Arc::new(snapshot));
    }

    fn level(nav: &Breakdown) -> &GraphFrame {
        nav.level(nav.answer().expect("ready answer"))
            .expect("drill-down resolves")
    }

    #[test]
    fn refresh_rank_change_keeps_same_label_turn_and_transcript_target() {
        let mut nav = Breakdown::default();
        publish(
            &mut nav,
            true,
            vec![turn(10, 20, vec![]), turn(30, 10, vec![])],
        );
        nav.enter(1);
        nav.page = 2;
        let list = nav.list_id();
        let target = level(&nav).turn.as_ref().unwrap().target;
        assert_eq!(target, Some(RowId(30)));

        nav.query = Some(GraphQuery {
            ticket: 1,
            range: None,
            as_of: 30,
        });
        publish(&mut nav, false, vec![]);
        assert!(!nav.at_root(), "an unready answer must not change the path");
        publish(
            &mut nav,
            true,
            vec![turn(30, 30, vec![]), turn(10, 20, vec![])],
        );
        assert!(
            !nav.at_root(),
            "the selected turn still exists at its new rank"
        );
        assert_eq!(nav.list_id(), list);
        assert_eq!(nav.page, 2);
        assert_eq!(level(&nav).turn.as_ref().unwrap().target, target);
    }

    #[test]
    fn nested_reorder_and_removal_restore_the_nearest_surviving_parent() {
        let mut nav = Breakdown::default();
        let group = |children| frame("tools", Some(Kind::Tool), children);
        let command = || frame("command", Some(Kind::Shell), vec![]);
        let operation = || frame("operation", Some(Kind::Tool), vec![]);
        publish(
            &mut nav,
            true,
            vec![turn(10, 20, vec![command(), group(vec![operation()])])],
        );
        nav.page = 1;
        nav.enter(0);
        nav.page = 2;
        nav.enter(1);
        nav.page = 3;
        nav.enter(0);
        nav.page = 4;

        publish(
            &mut nav,
            true,
            vec![turn(10, 20, vec![group(vec![operation()]), command()])],
        );
        assert_eq!(level(&nav).key, operation().key);
        assert_eq!(nav.page, 4);

        publish(&mut nav, true, vec![turn(10, 20, vec![group(vec![])])]);
        assert_eq!(level(&nav).key, group(vec![]).key);
        assert_eq!(nav.page, 3);

        publish(&mut nav, true, vec![turn(10, 20, vec![])]);
        assert_eq!(level(&nav).turn.as_ref().unwrap().entry, 10);
        assert_eq!(nav.page, 2);

        publish(&mut nav, true, vec![turn(30, 30, vec![])]);
        assert!(nav.at_root());
        assert_eq!(nav.page, 1);
    }
}
