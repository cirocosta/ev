//! Modal observation never enters the inline key-to-row note history.

use super::*;
use crate::md_preview::expanded::observe::{Keys, Observer};

#[test]
fn repeated_missing_owner_and_epoch_churn_keeps_one_weak_slot_and_no_inline_notes_or_loads() {
    let pictures = Pictures::none();
    let wake = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
    for owner in 1u64..40 {
        let observer = Arc::new(Observer::new(owner));
        pictures.attach_expanded(&observer);
        for epoch in 1..12 {
            drop(observer.advance(epoch));
            let keys = Arc::new(Keys(vec![
                ImageKey::of(&owner.to_le_bytes()).derive(&[epoch]),
            ]));
            observer.publish(epoch, keys).expect("active");
            assert_eq!(pictures.sample_expanded(&wake), Some(owner));
            assert_eq!(pictures.sample_expanded(&wake), None);
            assert!(pictures.rows.lock().is_empty());
            assert_eq!(pictures.store().stats().loads, 0);
        }
        let weak = Arc::downgrade(&observer);
        observer.close();
        pictures.clear_expanded(&observer);
        assert!(pictures.expanded.lock().upgrade().is_none());
        assert_eq!(pictures.sample_expanded(&wake), None);
        drop(observer);
        assert!(weak.upgrade().is_none());
    }
}

#[test]
fn a_stale_close_cannot_detach_a_new_owner_and_busy_ready_lookup_never_waits() {
    let pictures = Pictures::none();
    let old = Arc::new(Observer::new(1));
    let current = Arc::new(Observer::new(2));
    pictures.attach_expanded(&old);
    pictures.attach_expanded(&current);
    old.close();
    pictures.clear_expanded(&old);
    assert!(pictures.expanded.lock().ptr_eq(&Arc::downgrade(&current)));
    let diagram = Arc::new(diagram::layout("flowchart LR\nA-->B").expect("scene"));
    let key = Pictures::layout_key("flowchart LR\nA-->B");
    pictures
        .layouts
        .lock()
        .insert(key, Ok(Arc::clone(&diagram)));
    let guard = pictures.layouts.lock();
    assert!(
        pictures.ready_layout(key).is_none(),
        "busy lookup does not block or start layout"
    );
    drop(guard);
    assert!(Arc::ptr_eq(
        &pictures.ready_layout(key).expect("ready"),
        &diagram
    ));
    assert_eq!(pictures.store().stats().loads, 0);
}
