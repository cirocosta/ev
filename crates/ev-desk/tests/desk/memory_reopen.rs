//! A memory panel that leaves the screen and comes back watches anew:
//! what it took from the old watch says nothing of the new one, whose
//! generations count from the start again. A panel reopened after the
//! facts changed, with as many facts and the new watch at the generation
//! the old one was taken at, shows the new facts.

use crate::memory_rig::{self, Store, fact};

use std::time::{Duration, Instant};

use ev_desk::chrome::memory::Panel;
use ev_live::MemoryScope;
use ev_protocol::LEVEL_MACHINE;

/// Waits, without taking anything, until the panel's watch has published
/// a listing at generation `at` or later.
fn published(panel: &Panel, at: u64) -> u64 {
    let started = Instant::now();
    loop {
        let slot = panel.watch().expect("a watch").slot();
        let (snap, generation) = slot.load_with_generation();
        if snap.listed && generation >= at {
            return generation;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "never listed");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn texts(panel: &Panel) -> Vec<String> {
    panel
        .snap()
        .rows
        .iter()
        .map(|r| r.fact.text.clone())
        .collect()
}

#[test]
fn a_panel_reopened_after_the_facts_changed_shows_the_new_ones() {
    let (mut rig, server) = memory_rig::rig(Store {
        facts: vec![
            fact("a", LEVEL_MACHINE, "The old first fact."),
            fact("b", LEVEL_MACHINE, "The old second fact."),
        ],
        ..Store::default()
    });
    let scope = MemoryScope::Machine("alpha".into());
    let mut panel = Panel::default();
    panel.show_scope(rig.desk().hub(), &scope);
    let old = published(&panel, 1);
    assert!(panel.sync());
    assert_eq!(
        texts(&panel),
        ["The old first fact.", "The old second fact."]
    );
    // it leaves; meanwhile the store's facts change, as many as before
    panel.leave();
    server.store.lock().expect("store").facts = vec![
        fact("c", LEVEL_MACHINE, "The new first fact."),
        fact("d", LEVEL_MACHINE, "The new second fact."),
    ];
    panel.show_scope(rig.desk().hub(), &scope);
    let new = published(&panel, old);
    assert_eq!(new, old, "the new watch is where the old one was taken");
    panel.sync();
    assert_eq!(
        texts(&panel),
        ["The new first fact.", "The new second fact."]
    );
}
