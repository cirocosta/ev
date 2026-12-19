//! the worker cannot complete any image before the capacity-only wake.

use ev_draw::image::{Budgets, ImageState};

use super::*;

const TIMEOUT: Duration = Duration::from_secs(10);
const QUEUED: usize = 1024;

fn png() -> Arc<[u8]> {
    tiny_skia::Pixmap::new(2, 1)
        .unwrap()
        .encode_png()
        .unwrap()
        .into()
}

fn saturated() -> (Pictures, mpsc::Sender<()>) {
    let store = ImageStore::with_threads(Budgets::default(), 1);
    let (entered, started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    store.request(ImageKey::of(b"held worker"), move |_| {
        entered.send(()).unwrap();
        let _ = held.lock().recv_timeout(TIMEOUT);
        Pixels::from_straight(1, 1, vec![0; 4])
    });
    started.recv_timeout(TIMEOUT).unwrap();
    let pictures = Pictures::new(store.clone(), Arc::new(|_, _, _, done| done(Ok(png()))));
    for key in 1..=QUEUED {
        let key = ImageKey(key as u64);
        store.register(key, None, |_| Pixels::from_straight(1, 1, vec![0; 4]));
        pictures.demand_metadata(key, None);
    }
    assert_eq!(store.stats().pending, QUEUED + 1);
    assert!(
        pictures.deferred.lock().is_empty(),
        "admitted loads are never scanned"
    );
    (pictures, release)
}

fn resume(pictures: &Pictures, release: &mpsc::Sender<()>, key: ImageKey) {
    let store = pictures.store();
    assert!(matches!(
        store.peek(key),
        ImageState::Pending { size: None }
    ));
    assert_eq!(pictures.changed(), []);
    let generation = store.generation();
    store.remove(ImageKey(1));
    assert_ne!(store.generation(), generation);
    assert_eq!(store.stats().pending, QUEUED);
    assert!(pictures.changed().is_empty(), "no row changed yet");
    assert_eq!(store.stats().pending, QUEUED + 1, "reuse the free slot");
    assert!(pictures.deferred.lock().is_empty());
    release.send(()).unwrap();
    assert!(store.wait_idle(TIMEOUT));
    assert!(matches!(store.peek(key), ImageState::Ready(_)));
}

#[test]
fn document_without_a_drawable_resumes_when_a_slot_opens() {
    let (pictures, release) = saturated();
    let session = SessionKey::new("local", "preview");
    let key = ImageKey::of(b"document image");
    pictures
        .document_raster(key, png(), &session, None)
        .unwrap();
    resume(&pictures, &release, key);
    assert_eq!(pictures.changed(), [(session, key.0)]);
    assert_eq!(pictures.changed(), []);
}

#[test]
fn thumbnail_resumes_when_a_slot_opens() {
    let (pictures, release) = saturated();
    let session = SessionKey::new("local", "feed");
    let key = pictures.request_thumbnail(&session, "thumbnail", None, Some((&session, 7)));
    resume(&pictures, &release, key);
    assert_eq!(pictures.changed(), [(session, 7)]);
}

#[test]
fn mermaid_without_a_drawable_resumes_when_a_slot_opens() {
    let (pictures, release) = saturated();
    let session = SessionKey::new("local", "feed");
    let (key, layout) = pictures.layout_for("flowchart LR\nA --> B", Some((&session, 7)));
    assert!(matches!(layout, Layout::Pending));
    resume(&pictures, &release, key);
    assert!(pictures.ready_layout(key).is_some());
    assert_eq!(pictures.changed(), [(session, 7)]);
}

#[test]
fn a_full_queue_retains_only_distinct_live_metadata_and_rearms_after_one_slot() {
    let (pictures, release) = saturated();
    let session = SessionKey::new("local", "feed");
    for (blob, row) in [("one", 7), ("two", 8), ("one", 9)] {
        pictures.request_thumbnail(&session, blob, None, Some((&session, row)));
    }
    let key = ImageKey::of(b"retired document");
    pictures
        .document_raster(key, png(), &session, None)
        .unwrap();
    pictures.forget_document_raster(key);
    assert_eq!(pictures.deferred.lock().len(), 2);
    for (slot, remaining) in [(1, 1), (2, 0)] {
        pictures.store().remove(ImageKey(slot));
        assert_eq!(pictures.changed(), []);
        assert_eq!(pictures.deferred.lock().len(), remaining);
    }
    release.send(()).unwrap();
    assert!(pictures.store().wait_idle(TIMEOUT));
    assert_eq!(
        pictures.changed(),
        [(session.clone(), 7), (session.clone(), 8), (session, 9)]
    );
}
