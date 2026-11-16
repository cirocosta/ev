//! hold image answers until the geometry assertion, then refuse explicitly.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_desk::pictures::{Fetch, Pictures};
use ev_draw::image::ImageStore;
use ev_live::RequestError;

use super::Bench;

type Answer = Box<dyn FnOnce(Result<Arc<[u8]>, RequestError>) + Send>;
type Waiting = Mutex<Option<Vec<Answer>>>;

pub(super) struct Hold(Arc<Waiting>);

impl Hold {
    pub(super) fn new(bench: &mut Bench) -> Self {
        let waiting = Arc::new(Mutex::new(Some(Vec::new())));
        // the fixture, not Pictures or a queued load, owns pending answers.
        let weak = Arc::downgrade(&waiting);
        let fetch: Fetch = Arc::new(move |_, _, done| {
            if let Some(waiting) = weak.upgrade() {
                let mut guard = waiting
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(answers) = &mut *guard {
                    answers.push(done);
                    return;
                }
            }
            // queued workers starting after cleanup cannot retain a new answer.
            done(Err(RequestError::new("no blobs here")));
        });
        bench.prepare.pictures = Arc::new(Pictures::new(ImageStore::new(), fetch));
        Self(waiting)
    }

    fn refuse(&self) {
        let answers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        for done in answers.into_iter().flatten() {
            done(Err(RequestError::new("no blobs here")));
        }
    }

    pub(super) fn finish(&self, bench: &Bench) {
        self.refuse();
        assert!(
            bench
                .prepare
                .pictures
                .store()
                .wait_idle(Duration::from_secs(10)),
            "all controlled image loads ended"
        );
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        // assertion unwinding also releases blocked workers.
        self.refuse();
    }
}

#[test]
fn default_none_fetch_can_finish_before_the_first_geometry_paint() {
    let bench = Bench::new();
    let item = super::attachment("gone.png", "image/png", 100, (640, 480));
    let row = super::attachments_row(vec![item.clone()]);
    bench.prepare.pictures.request(
        &bench.prepare.session,
        &item.blob,
        ev_desk::pictures::Variant::Thumb,
        Some((item.width, item.height)),
    );
    assert!(
        bench
            .prepare
            .pictures
            .store()
            .wait_idle(Duration::from_secs(10))
    );
    let painted = bench.paint(&row, 900.0, 1.0);
    assert_eq!(painted.chunk.images(), []);
    assert!(painted.has_text("Image failed") && painted.has_text("no blobs"));
    eprintln!("default-none completion before first paint: 0 image draws (Failed, not Pending)");
}
