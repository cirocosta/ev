//! The real SVG request through a counting allocator on the calling thread.
//! This test binary has its own global allocator.

use std::sync::Arc;
use std::time::Duration;

use ev_desk::pictures::Pictures;
use ev_gauge::alloc::{Counting, installed, thread_counts};

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn warm_svg_requests_reuse_the_rows_source() {
    assert!(installed());
    let start = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><rect width="32" height="16" fill="#346bc8"/><!--"##;
    let end = "--></svg>";
    let source: Arc<str> = format!(
        "{start}{}{end}",
        " ".repeat((64 << 10) - start.len() - end.len())
    )
    .into();
    let pictures = Pictures::none();
    let store = pictures.store();
    let registration = pictures.request_svg(&source, (32, 16)).unwrap();
    let key = registration.key();
    store.demand(key);
    assert!(store.wait_idle(Duration::from_secs(5)));
    let before = store.stats();
    assert_eq!(before.loads, 1);
    assert_eq!(before.ready, 1);

    let initial = thread_counts();
    for _ in 0..1000 {
        assert_eq!(pictures.request_svg(&source, (32, 16)).unwrap().key(), key);
    }
    let end = thread_counts();
    let allocated = (end.0 - initial.0, end.1 - initial.1);
    eprintln!("1,000 warm SVG lookups, allocations/bytes: {allocated:?}");
    assert!(allocated.1 < source.len() as u64);
    let after = store.stats();
    assert_eq!((after.loads, after.uploads), (before.loads, before.uploads));
    assert_eq!(allocated, (0, 0));
    drop(registration);
    assert!(!store.contains(key));
}
