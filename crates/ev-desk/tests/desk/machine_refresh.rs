//! Refresh stays pending until its own discovery and health check end.

use crate::common::machine::{self, Call};

#[test]
fn an_old_poll_cannot_finish_refresh_and_a_failed_check_keeps_the_report() {
    let (mut rig, server) = machine::page();
    let Call::Info(old) = server.next() else {
        panic!("initial poll")
    };
    rig.click_label("Refresh");
    rig.nudge();
    assert!(rig.rect_of("Refreshing\u{2026}").is_some());
    old.send(Ok(machine::info())).expect("old poll waits");
    let Call::Discovery(discover) = server.next() else {
        panic!("refresh rediscovers first")
    };
    machine::published(&mut rig, |snap| snap.polled);
    assert!(
        rig.rect_of("Refreshing\u{2026}").is_some(),
        "old health cannot finish the click"
    );
    assert!(rig.rect_of("2.0 of 8 CPUs").is_some());
    // the pending action is disabled; another click sends nothing
    rig.click_label("Refreshing\u{2026}");
    rig.nudge();
    server.no_call();
    discover.send(Ok(())).expect("discovery waits");
    let Call::Info(fresh) = server.next() else {
        panic!("health follows discovery")
    };
    fresh
        .send(Err(ev_live::RequestError::new("connection refused")))
        .expect("fresh poll waits");
    machine::published(&mut rig, |snap| snap.refreshed == 1);
    assert!(rig.rect_of("Refresh").is_some());
    assert!(rig.rect_of("connection refused").is_some());
    assert!(
        rig.rect_of("2.0 of 8 CPUs").is_some(),
        "last good report stays"
    );
    assert!(
        rig.rect_of("Server build fixture \u{b7} last-known (disconnected)")
            .is_some()
    );
    server.no_call();
}

#[test]
fn a_late_discovery_of_a_closed_page_cannot_change_the_reopened_page() {
    let (mut rig, server) = machine::page();
    let Call::Info(first) = server.next() else {
        panic!("initial poll")
    };
    first.send(Ok(machine::info())).expect("poll waits");
    machine::published(&mut rig, |snap| snap.polled);
    rig.click_label("Refresh");
    let Call::Discovery(old) = server.next() else {
        panic!("discovery")
    };
    rig.click_label("Back to app");
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    let Call::Info(new) = server.next() else {
        panic!("new page starts a new watch")
    };
    // either cancellation already dropped the old answer, or it is
    // delivered only to the old watch's slot
    let _ = old.send(Err(ev_live::RequestError::new("old discovery")));
    new.send(Ok(machine::info())).expect("new poll waits");
    machine::published(&mut rig, |snap| snap.polled);
    assert!(rig.rect_of("Refresh").is_some());
    assert!(rig.rect_of("old discovery").is_none());
    assert!(rig.rect_of("2.0 of 8 CPUs").is_some());
}
