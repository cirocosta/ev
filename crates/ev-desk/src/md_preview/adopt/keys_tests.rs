//! Real worker answers and bounded retirement prove key-map ownership without
//! adding a visible control or exposing a production/probe API.

use std::sync::{Arc, Weak, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::image::ImageKey;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Waker};
use ev_live::{Config, Firehose, Params, SessionKey, Wakes};
use ev_ui::{Context, surface::Pool};

use super::*;
use crate::pictures::Pictures;
use crate::theme::Styles;

const WAIT: Duration = Duration::from_secs(20);
const SOURCE: &str = "---\ntitle: Keys\n---\n\n```mermaid\nflowchart LR\nA-->B\n```\n\n```svg\n<svg/>\n```\n\n```rust\nlet n = 1;\n```\n\n```mermaid\nflowchart TB\nX-->Y\n```\n";

type MapEnd = (Weak<DiagramKeys>, mpsc::Receiver<ThreadId>);

pub(super) struct Fixture {
    pub(super) preview: MdPreview,
    hub: Hub,
    retirement: Retirement,
    pub(super) geometry: Geometry,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 14);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let pool = Arc::new(Pool::inline(
            Arc::clone(&shaper),
            atlas.clone(),
            arena.clone(),
        ));
        let cx = Context {
            shaper: Arc::clone(&shaper),
            shapes: Arc::new(ShapeCache::new(1 << 20)),
            atlas,
            arena,
            pool,
            scale: 2.0,
            waker: Waker::new(Arc::default(), Arc::new(|| {})),
            appearance: Appearance::Dark,
        };
        let pictures = Arc::new(Pictures::none());
        let preview = MdPreview::new(
            &cx,
            &Styles::new(&*shaper),
            &pictures,
            SessionKey::new("alpha", "preview"),
            0,
        );
        let source = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..Params::default()
        }));
        source.pause_live();
        let hub = Hub::new(source, Wakes::new(|| {}), Config::default());
        Self {
            preview,
            hub,
            retirement: Retirement::default(),
            geometry: Geometry {
                width: 640.0f32.to_bits(),
                height: 480.0f32.to_bits(),
                scale: 2.0f32.to_bits(),
                theme: 0,
            },
        }
    }

    fn revision(number: u64) -> FileRevision {
        FileRevision {
            editor: 0,
            generation: 0,
            number,
        }
    }

    pub(super) fn answer(&mut self, text: &str, revision: u64) -> Answer {
        let snapshot = ev_edit::buffer::Snapshot::from_text(text);
        let (sent, received) = mpsc::channel();
        self.preview.sync(
            &self.hub,
            (PreviewText::Editor(snapshot), Self::revision(revision)),
            self.geometry,
            None,
            move |answer| {
                sent.send(answer).expect("answer receiver");
            },
        );
        received.recv_timeout(WAIT).expect("worker answer")
    }

    pub(super) fn install(&mut self, answer: Answer, revision: u64) {
        self.preview.answer(answer, &self.hub, &self.retirement);
        let candidate = self
            .preview
            .candidate
            .take()
            .expect("post-layout candidate");
        self.preview.accept(
            candidate,
            &PreviewBasis {
                revision: Self::revision(revision),
                route: None,
            },
            false,
            self.geometry,
            &self.hub,
            &self.retirement,
        );
    }

    fn release(&self, (weak, dropped): &MapEnd) {
        assert!(weak.strong_count() > 0, "map must wait for held retirement");
        self.retirement.hold(false);
        let on = dropped.recv_timeout(WAIT).expect("map's fields dropped");
        assert_ne!(on, thread::current().id(), "last map ownership left on UI");
        assert_eq!(weak.strong_count(), 0);
    }
}

#[test]
fn an_empty_document_from_a_different_load_discards_a_pending_editor_handoff() {
    let mut f = Fixture::new();
    let editor = FileRevision {
        editor: 99,
        ..Fixture::revision(3)
    };
    f.preview.navigate_editor_line(360, editor);
    assert_eq!(f.preview.handoff_line(Some(editor)), Some(360));
    let answer = f.answer("", 1);
    f.install(answer, 1);
    assert!(f.preview.document().is_empty());
    assert_eq!(f.preview.handoff_line(Some(editor)), None);
}

#[test]
fn a_finished_find_is_not_frame_ready_while_rows_are_suppressed() {
    let mut f = Fixture::new();
    let answer = f.answer("Saved text\n", 1);
    f.install(answer, 1);
    let rows = f.preview.list.feed().rows().clone();
    f.preview.start_search(&f.preview.waker.clone());
    let search = f.preview.search().unwrap();
    search.start(rows, "Saved");
    let until = std::time::Instant::now() + WAIT;
    while !search.ready() {
        assert!(
            std::time::Instant::now() < until,
            "Find result did not arrive"
        );
        thread::sleep(Duration::from_millis(1));
    }
    assert!(f.preview.search_ready());
    f.preview.detach_source(Some(Fixture::revision(0)));
    assert!(f.preview.words().is_some());
    assert!(!f.preview.search_ready(), "status pages do not poll Find");
}

#[test]
fn a_route_change_rejects_a_candidate_for_the_same_saved_revision() {
    let mut f = Fixture::new();
    let root = Arc::from("/workspace");
    f.preview
        .set_image_source(&SessionKey::new("alpha", "a"), &root, "notes.md");
    let answer = f.answer("Saved text\n", 1);
    f.preview.detach_source(Some(Fixture::revision(1)));
    f.preview
        .rebind_image_source(&SessionKey::new("alpha", "b"), &root, "notes.md");
    f.install(answer, 1);
    assert_eq!(
        f.preview.shown(),
        None,
        "old route cannot install its build"
    );
    let answer = f.answer("Saved text\n", 1);
    f.install(answer, 1);
    assert_eq!(f.preview.shown(), Some(1));
}

fn map_end(answer: &Answer) -> MapEnd {
    let mut payload = answer.built.lock().expect("payload");
    let map = &mut payload.as_mut().expect("unclaimed build").diagram_keys;
    let (sent, received) = mpsc::channel();
    Arc::get_mut(map).expect("one map owner").observe_drop(sent);
    (Arc::downgrade(map), received)
}

#[test]
fn worker_keys_cover_only_accepted_mermaid_rows_with_the_exact_layout_hash() {
    use ev_live::RowBody;
    use ev_live::row::model::BlockKind;

    let mut f = Fixture::new();
    let answer = f.answer(SOURCE, 7);
    let payload = answer.built.lock().expect("payload");
    let built = payload.as_ref().expect("built");
    let map = &built.diagram_keys;
    assert_ne!(
        map.built_on.expect("worker-built map"),
        thread::current().id()
    );
    let expected: Vec<_> = answer
        .result
        .as_ref()
        .expect("document")
        .doc
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) if matches!(block.kind, BlockKind::Diagram { .. }) => {
                Some((row.id.0, ImageKey::of(block.text.as_bytes()).derive(&[3])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(expected.len(), 2);
    assert_eq!(map.map.len(), expected.len());
    for (row, key) in expected {
        assert_eq!(map.map.get(&row), Some(&key));
    }
    drop(payload);
    answer.retire(&f.hub, &f.retirement);
}

#[test]
fn accepted_map_moves_once_and_its_displaced_owner_retires_with_built() {
    let mut f = Fixture::new();
    let first = f.answer(SOURCE, 1);
    let first_end = map_end(&first);
    f.install(first, 1);
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &first_end.0.upgrade().expect("installed map")
    ));
    f.retirement.hold(true);
    let next = f.answer("```mermaid\nflowchart LR\nC-->D\n```", 2);
    let next_end = map_end(&next);
    let duplicate = next.clone();
    f.install(next, 2);
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &next_end.0.upgrade().expect("new map")
    ));
    f.preview.answer(duplicate, &f.hub, &f.retirement);
    assert!(f.preview.candidate.is_none());
    assert!(
        next_end.0.strong_count() > 0,
        "duplicate cannot retire installed keys"
    );
    f.release(&first_end);
    f.retirement.hold(true);
    let Fixture {
        preview,
        hub,
        retirement,
        ..
    } = f;
    retirement.retire(&hub, Box::new(preview));
    assert!(next_end.0.strong_count() > 0);
    retirement.hold(false);
    assert_ne!(
        next_end
            .1
            .recv_timeout(WAIT)
            .expect("whole-view map dropped"),
        thread::current().id()
    );
    assert_eq!(next_end.0.strong_count(), 0);
}

#[test]
fn theme_geometry_rejection_retains_current_map_and_retires_unaccepted_map() {
    let mut f = Fixture::new();
    let initial = f.answer(SOURCE, 1);
    f.install(initial, 1);
    let current = Arc::downgrade(&f.preview.diagram_keys);
    let rejected = f.answer(SOURCE, 2);
    let end = map_end(&rejected);
    f.geometry.theme += 1;
    f.preview.theme_epoch += 1;
    f.retirement.hold(true);
    f.install(rejected, 2);
    assert_eq!(f.preview.shown(), Some(1));
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &current.upgrade().expect("old map")
    ));
    assert!(f.preview.asked.is_none());
    f.release(&end);
    let expected = f.preview.diagram_keys.map.clone();
    let retry = f.answer(SOURCE, 2);
    let retry_map = map_end(&retry);
    f.install(retry, 2);
    assert_eq!(f.preview.shown(), Some(2));
    assert_eq!(
        f.preview.diagram_keys.map, expected,
        "layout identity is theme independent"
    );
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &retry_map.0.upgrade().expect("retry map")
    ));
}

#[test]
fn foreign_generation_answer_never_adopts_its_keys() {
    let mut f = Fixture::new();
    let mut stale = f.answer(SOURCE, 1);
    let end = map_end(&stale);
    stale.generation = stale.generation.wrapping_add(1);
    f.retirement.hold(true);
    f.preview.answer(stale, &f.hub, &f.retirement);
    assert!(f.preview.candidate.is_none());
    assert_eq!(f.preview.shown(), None);
    assert!(f.preview.diagram_keys.map.is_empty());
    f.release(&end);
}

#[test]
fn only_a_current_refusal_clears_keys_and_retires_the_old_map() {
    let mut f = Fixture::new();
    let first = f.answer(SOURCE, 1);
    let old = map_end(&first);
    f.install(first, 1);
    let invalid = "line\n".repeat(4001);
    let superseded = f.answer(&invalid, 2);
    assert!(superseded.result.is_err());
    let rejected = map_end(&superseded);
    f.retirement.hold(true);
    f.install(superseded, 3);
    assert_eq!(f.preview.shown(), Some(1));
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &old.0.upgrade().unwrap()
    ));
    f.release(&rejected);

    f.retirement.hold(true);
    let refusal = f.answer(&invalid, 3);
    assert!(refusal.result.is_err());
    let empty = map_end(&refusal);
    f.install(refusal, 3);
    assert_eq!(f.preview.shown(), Some(3));
    assert!(f.preview.diagram_keys.map.is_empty());
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &empty.0.upgrade().expect("empty map")
    ));
    f.release(&old);
}

#[test]
fn revisions_outside_the_editor_and_preview_interval_cannot_replace_keys() {
    let mut f = Fixture::new();
    let first = f.answer(SOURCE, 2);
    f.install(first, 2);
    let current = Arc::downgrade(&f.preview.diagram_keys);
    for revision in [1, 4] {
        let other = f.answer("No diagrams.\n", revision);
        let end = map_end(&other);
        f.retirement.hold(true);
        f.install(other, 3);
        assert_eq!(f.preview.shown(), Some(2));
        assert!(Arc::ptr_eq(
            &f.preview.diagram_keys,
            &current.upgrade().unwrap()
        ));
        f.release(&end);
    }
}

#[test]
fn fallback_and_literal_metadata_do_not_acquire_diagram_keys() {
    let over = format!("```mermaid\n{}\n```", "x".repeat(20 << 10));
    let literal = "---\n- invalid\n```\n```mermaid\nflowchart LR\nA-->B\n```\n---\n";
    for source in [&*over, literal] {
        let mut f = Fixture::new();
        let answer = f.answer(source, 1);
        assert!(answer.result.is_ok(), "source fallback stays accepted");
        let payload = answer.built.lock().expect("payload");
        assert!(payload.as_ref().expect("built").diagram_keys.map.is_empty());
        drop(payload);
        answer.retire(&f.hub, &f.retirement);
    }
}

#[test]
fn map_adoption_preserves_reader_choices_and_rejects_a_changed_reader() {
    let mut f = Fixture::new();
    let first = f.answer(SOURCE, 1);
    f.install(first, 1);
    let id = *f.preview.diagram_keys.map.keys().next().expect("diagram");
    let at = f.preview.view.surface().row_index(id).expect("piece");
    f.preview.toggle_source(at);
    let sources = Arc::clone(f.preview.list.feed().sources());
    let next = f.answer(&format!("{SOURCE}\nNew paragraph."), 2);
    f.install(next, 2);
    assert!(Arc::ptr_eq(f.preview.list.feed().sources(), &sources));
    assert!(f.preview.list.feed().sources().contains(&id));
    let current = Arc::downgrade(&f.preview.diagram_keys);
    let rejected = f.answer(SOURCE, 3);
    let end = map_end(&rejected);
    let at = f.preview.view.surface().row_index(id).expect("piece");
    f.preview.toggle_source(at);
    f.retirement.hold(true);
    f.install(rejected, 3);
    assert_eq!(f.preview.shown(), Some(2));
    assert!(!f.preview.list.feed().sources().contains(&id));
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &current.upgrade().expect("current map")
    ));
    f.release(&end);
}

#[test]
fn stale_ticket_keys_neither_replace_current_map_nor_clear_the_outstanding_request() {
    let mut f = Fixture::new();
    let first = f.answer(SOURCE, 1);
    f.install(first, 1);
    let current = Arc::downgrade(&f.preview.diagram_keys);
    let mut wrong = f.answer("```mermaid\nflowchart LR\nC-->D\n```", 2);
    let end = map_end(&wrong);
    let ticket = f.preview.asked.expect("current request").ticket;
    wrong.ticket = wrong.ticket.wrapping_sub(1);
    f.retirement.hold(true);
    f.preview.answer(wrong, &f.hub, &f.retirement);
    assert_eq!(f.preview.asked.expect("still current").ticket, ticket);
    assert!(f.preview.candidate.is_none());
    assert_eq!(f.preview.shown(), Some(1));
    assert!(Arc::ptr_eq(
        &f.preview.diagram_keys,
        &current.upgrade().expect("current map")
    ));
    f.release(&end);
}
