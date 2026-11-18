//! real accepted candidates supersede scans at the publication boundary.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ev_host::Waker;
use ev_ui::FrameRequest;
use ev_ui::surface::Anchor;

use super::keys_tests::Fixture;

const WAIT: Duration = Duration::from_secs(20);
const OLD: &str = "needle old\n";
const NEW: &str = "needle new first\n\nneedle new second\n";

struct Frames;

impl FrameRequest for Frames {
    fn request_frame(&mut self) {}
}

struct Scans {
    entered: mpsc::Receiver<u64>,
    release: Option<mpsc::Sender<()>>,
    finished: mpsc::Receiver<u64>,
    pending: Arc<AtomicBool>,
    wakes: Arc<AtomicUsize>,
}

impl Scans {
    fn start(f: &mut Fixture, held: Option<u64>, query: &str) -> Self {
        let pending = Arc::new(AtomicBool::new(false));
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&wakes);
        let notify = Waker::new(
            Arc::clone(&pending),
            Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        );
        f.preview.start_search(&notify);
        let search = f.preview.search().expect("active Find");
        let (enter, entered) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let (finish, finished) = mpsc::channel();
        search.test_scan_hooks(
            Arc::new(move |generation| {
                if Some(generation) == held {
                    enter.send(generation).expect("entry observer");
                    released
                        .lock()
                        .expect("one held scan")
                        // leave the caller's shorter completion guard time
                        // to unwind and release us on a failing assertion.
                        .recv_timeout(WAIT * 2)
                        .expect("release held scan");
                }
            }),
            Arc::new(move |generation| {
                let _ = finish.send(generation);
            }),
        );
        search.field.set_text(query);
        f.preview.search_changed();
        Self {
            entered,
            release: Some(release),
            finished,
            pending,
            wakes,
        }
    }

    fn entered(&self, generation: u64) {
        assert_eq!(
            self.entered
                .recv_timeout(WAIT)
                .expect("scan held before publication"),
            generation
        );
    }

    fn finished(&self, generation: u64) {
        assert_eq!(
            self.finished
                .recv_timeout(WAIT)
                .expect("scan finished publication decision"),
            generation
        );
    }

    fn release(&mut self) {
        self.release
            .take()
            .expect("one release")
            .send(())
            .expect("held scan");
    }
}

impl Drop for Scans {
    fn drop(&mut self) {
        // an assertion must not strand the real worker at our test hook.
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

fn fixture() -> Fixture {
    let mut f = Fixture::new();
    let answer = f.answer(OLD, 1);
    f.install(answer, 1);
    f
}

fn assert_matches(f: &mut Fixture, count: usize) -> u64 {
    let rows: Vec<_> = f
        .preview
        .document()
        .rows
        .iter()
        .map(|row| row.id.0)
        .collect();
    let search = f.preview.search().expect("Find");
    assert!(!search.scanning() && !search.is_stale());
    assert_eq!(search.set().len(), count);
    for at in 0..count {
        assert!(rows.contains(&search.set().get(at).expect("match").row));
    }
    search.set().epoch()
}

#[test]
fn accepted_rows_scan_before_a_superseded_scan_releases_and_late_work_cannot_publish() {
    let mut f = fixture();
    let mut scans = Scans::start(&mut f, Some(1), "needle");
    scans.entered(1);
    let answer = f.answer(NEW, 2);
    f.install(answer, 2);
    assert_eq!(f.preview.shown(), Some(2));
    // B must finish while A is still held after its last cancel check.
    scans.finished(2);
    f.preview.frame_search(&mut Frames);
    let epoch = assert_matches(&mut f, 2);
    let current = f.preview.search().expect("Find").current();
    scans.pending.store(false, Ordering::Release);
    let wakes = scans.wakes.load(Ordering::SeqCst);
    scans.release();
    scans.finished(1);
    assert!(!f.preview.search_ready());
    assert_eq!(scans.wakes.load(Ordering::SeqCst), wakes);
    f.preview.frame_search(&mut Frames);
    assert_eq!(assert_matches(&mut f, 2), epoch);
    assert_eq!(f.preview.search().expect("Find").current(), current);
}

#[test]
fn accepting_rows_discards_an_unread_old_completion_before_the_next_frame() {
    let mut f = fixture();
    let mut scans = Scans::start(&mut f, Some(2), "needle");
    scans.finished(1);
    assert!(f.preview.search_ready());
    let epoch = f.preview.search().expect("Find").set().epoch();
    let answer = f.answer(NEW, 2);
    f.install(answer, 2);
    assert!(
        !f.preview.search_ready(),
        "old completion lost publication authority at acceptance"
    );
    scans.entered(2);
    f.preview.frame_search(&mut Frames);
    let search = f.preview.search().expect("Find");
    assert!(search.scanning());
    assert_eq!(
        search.set().epoch(),
        epoch,
        "old completion was not adopted"
    );
    assert_eq!(search.set().len(), 0);
    scans.release();
    scans.finished(2);
    f.preview.frame_search(&mut Frames);
    assert_matches(&mut f, 2);
}

#[test]
fn a_geometry_rejected_candidate_does_not_supersede_the_current_scan() {
    let mut f = fixture();
    let mut scans = Scans::start(&mut f, Some(1), "needle");
    scans.entered(1);
    let answer = f.answer(NEW, 2);
    f.geometry.theme += 1;
    f.install(answer, 2);
    assert_eq!(f.preview.shown(), Some(1));
    scans.release();
    scans.finished(1);
    f.preview.frame_search(&mut Frames);
    assert_matches(&mut f, 1);
    assert!(matches!(
        scans.finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn an_empty_build_overtaken_by_undo_keeps_rows_anchor_and_find() {
    let mut f = fixture();
    let scans = Scans::start(&mut f, None, "needle");
    scans.finished(1);
    f.preview.frame_search(&mut Frames);
    let epoch = assert_matches(&mut f, 1);
    let document = Arc::clone(f.preview.document());
    let anchor = Anchor::Row {
        id: document.rows.get(0).expect("installed paragraph").id.0,
        offset: -7.0,
    };
    f.preview.view.surface_mut().scroll_to(anchor);

    // the worker captured cut-all at revision 2 before Undo restored the body.
    let empty = f.answer("", 2);
    assert!(
        empty
            .result
            .as_ref()
            .expect("valid empty document")
            .doc
            .is_empty()
    );
    f.install(empty, 3);
    assert_eq!(f.preview.shown(), Some(1));
    assert!(Arc::ptr_eq(f.preview.document(), &document));
    assert_eq!(f.preview.view.surface().anchor(), anchor);
    assert_eq!(assert_matches(&mut f, 1), epoch);

    let restored = f.answer(OLD, 3);
    f.install(restored, 3);
    assert_eq!(f.preview.shown(), Some(3));
    scans.finished(2);
    f.preview.frame_search(&mut Frames);
    assert_matches(&mut f, 1);

    let still_empty = f.answer("", 4);
    f.install(still_empty, 4);
    assert_eq!(f.preview.shown(), Some(4));
    assert_eq!(f.preview.words(), Some(crate::md_preview::EMPTY));
}

#[test]
fn accepted_rows_with_an_empty_query_start_no_scan() {
    let mut f = fixture();
    let scans = Scans::start(&mut f, None, "");
    let answer = f.answer(NEW, 2);
    f.install(answer, 2);
    f.preview.frame_search(&mut Frames);
    assert_matches(&mut f, 0);
    assert!(!f.preview.search_ready());
    assert_eq!(scans.wakes.load(Ordering::SeqCst), 0);
    assert!(matches!(
        scans.finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}
