//! New private protocol scaffold: these are not regressions of a product caller.

mod support;

use std::thread;
use support::{Descriptor, Event, Harness};

#[tokio::test(flavor = "current_thread")]
async fn reserved_empty_r0_keeps_receiver_alive_after_page_close() {
    let ui = thread::current().id();
    let (mut harness, page) = Harness::start().await;
    harness.submit(Descriptor::new(1));
    harness.result(1).await;
    let acquired = page.take().expect("candidate takes R0");
    drop(page);
    harness
        .trace
        .until(|events| {
            events.contains(&Event::WaitingReserved) || events.contains(&Event::IndicesDrained)
        })
        .await;
    assert!(
        harness.trace.has(Event::WaitingReserved),
        "reserved-empty R0 must keep cleanup receiver alive"
    );
    assert!(!harness.trace.has(Event::IndicesDrained));
    drop(acquired);
    harness.finish().await;
    harness.trace.assert_off_ui(ui);
}

use std::panic::{AssertUnwindSafe, catch_unwind};
use support::{Fault, Kind, Page};

async fn adopt(harness: &Harness, page: &mut Page, descriptor: Descriptor) {
    harness.submit(descriptor);
    harness.result(descriptor.serial).await;
    assert!(page.accept(page.take().expect("credit available"), descriptor, false));
    assert_eq!(page.tag(), Some(descriptor));
}

#[tokio::test(flavor = "current_thread")]
async fn one_active_build_keeps_only_the_latest_waiting_descriptor() {
    let ui = thread::current().id();
    let (mut harness, mut page) = Harness::start().await;
    harness.hold_build();
    harness.submit(Descriptor::new(1));
    harness.trace.event(Event::Started(1)).await;
    harness.submit(Descriptor::new(2));
    harness.submit(Descriptor::new(3));
    harness.release_build();
    harness.result(3).await;
    let candidate = page.take().expect("newest result");
    assert_eq!(candidate.tag().serial, 3);
    assert!(page.accept(candidate, Descriptor::new(3), false));
    assert!(
        !harness.trace.has(Event::Started(2)),
        "the intermediate descriptor owns no index"
    );
    assert_eq!(
        harness.trace.rows_dropped(1),
        128,
        "replaced result/base retired on worker"
    );
    drop(page);
    harness.finish().await;
    assert_eq!(harness.trace.rows_dropped(2), 0);
    assert_eq!(harness.trace.rows_dropped(3), 128);
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn close_while_fill_is_held_discards_active_and_latest_off_ui() {
    let ui = thread::current().id();
    let (mut harness, page) = Harness::start().await;
    harness.hold_build();
    let mut descriptor = Descriptor::new(1);
    descriptor.rows = 10_000;
    harness.submit(descriptor);
    harness.trace.event(Event::Started(1)).await;
    harness.submit(Descriptor::new(2));
    drop(page);
    harness.release_build();
    harness.finish().await;
    assert!(!harness.trace.has(Event::Published(1)));
    assert!(!harness.trace.has(Event::Started(2)));
    assert_eq!(harness.trace.rows_dropped(1), 20_000);
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn occupied_r0_prevents_taking_result_but_r1_still_accepts_close() {
    let ui = thread::current().id();
    let (mut harness, mut page) = Harness::start().await;
    adopt(&harness, &mut page, Descriptor::new(1)).await;
    harness.submit(Descriptor::new(2));
    harness.result(2).await;
    harness.hold_build();
    harness.submit(Descriptor::new(3));
    harness.trace.event(Event::Started(3)).await;
    harness.hold_retire();
    assert!(page.accept(page.take().unwrap(), Descriptor::new(2), false));
    harness.release_build();
    harness.result(3).await;
    harness.trace.event(Event::RetireEntered).await;
    assert!(
        page.take().is_none(),
        "result remains worker-owned without R0 credit"
    );
    drop(page); // final live fits R1 while R0 remains occupied
    harness.release_retire();
    harness.finish().await;
    for serial in 1..=3 {
        assert_eq!(harness.trace.rows_dropped(serial), 128);
    }
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn empty_initial_credit_release_wakes_worker_after_page_close() {
    let ui = thread::current().id();
    let (mut harness, mut page) = Harness::start().await;
    harness.submit(Descriptor::new(1));
    harness.result(1).await;
    let mut acquired = page.take().unwrap();
    acquired.adopt(&mut page, false); // candidate now lives in Page; R0 is empty
    drop(page);
    harness.trace.event(Event::WaitingReserved).await;
    assert!(
        harness.trace.roots_gone(),
        "R1 drained before empty credit release"
    );
    assert!(!harness.trace.has(Event::IndicesDrained));
    drop(acquired); // this empty release is the only wake before IndicesDrained
    harness.finish().await;
    assert_eq!(harness.trace.rows_dropped(1), 128);
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn stale_binding_tags_return_complete_candidates_without_touching_live() {
    for field in 0..6 {
        let ui = thread::current().id();
        let (mut harness, mut page) = Harness::start().await;
        adopt(&harness, &mut page, Descriptor::new(1)).await;
        let candidate = Descriptor::new(2);
        harness.submit(candidate);
        harness.result(2).await;
        let mut expected = candidate;
        match field {
            0 => expected.incarnation += 1,
            1 => expected.projection += 1,
            2 => expected.width = 321.0_f32.to_bits(),
            3 => expected.scale = 1.0_f32.to_bits(),
            4 => expected.disclosed = true,
            5 => expected.rows += 1,
            _ => unreachable!(),
        }
        assert!(!page.accept(page.take().unwrap(), expected, false));
        assert_eq!(page.tag(), Some(Descriptor::new(1)));
        drop(page);
        harness.finish().await;
        assert_eq!(harness.trace.rows_dropped(2), 128);
        harness.trace.assert_off_ui(ui);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unwind_between_two_adoptions_returns_both_mixed_batches_off_ui() {
    let ui = thread::current().id();
    let (mut harness, mut page) = Harness::start().await;
    adopt(&harness, &mut page, Descriptor::new(1)).await;
    harness.submit(Descriptor::new(2));
    harness.result(2).await;
    let acquired = page.take().unwrap();
    let answer = catch_unwind(AssertUnwindSafe(|| {
        page.accept(acquired, Descriptor::new(2), true)
    }));
    assert!(answer.is_err());
    drop(page);
    harness.finish().await;
    for serial in 1..=2 {
        assert_eq!(harness.trace.rows_dropped(serial), 128);
        for kind in [Kind::Root, Kind::Index] {
            assert_eq!(harness.trace.events().iter().filter(|event| matches!(event, Event::Dropped { kind: got, serial: tag, .. } if *got == kind && *tag == serial)).count(), 2);
        }
    }
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn build_failures_keep_old_view_and_receiver_until_close() {
    for fault in [Fault::Before, Fault::During, Fault::After] {
        let ui = thread::current().id();
        let (mut harness, mut page) = Harness::start().await;
        adopt(&harness, &mut page, Descriptor::new(1)).await;
        let mut next = Descriptor::new(2);
        next.fault = fault;
        harness.submit(next);
        harness.trace.event(Event::Failed).await;
        assert_eq!(page.tag(), Some(Descriptor::new(1)));
        assert!(page.notice().is_some());
        assert!(page.take().is_none());
        harness.submit(Descriptor::new(3));
        drop(page);
        harness.finish().await;
        assert!(
            !harness.trace.has(Event::Started(3)),
            "no inline/automatic build fallback"
        );
        assert_eq!(harness.trace.rows_dropped(1), 128);
        assert_eq!(harness.trace.rows_dropped(2), 128);
        harness.trace.assert_off_ui(ui);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn service_panic_drains_a_guard_that_outlives_page() {
    let ui = thread::current().id();
    let (mut harness, page) = Harness::start().await;
    harness.submit(Descriptor::new(1));
    harness.result(1).await;
    let acquired = page.take().unwrap();
    harness.fail_service();
    harness.trace.event(Event::Failed).await;
    drop(page);
    harness.trace.event(Event::WaitingReserved).await;
    assert!(!harness.trace.has(Event::IndicesDrained));
    drop(acquired);
    harness.finish().await;
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn a_late_prepare_keeps_only_a_row_after_its_root_and_index_are_gone() {
    let ui = thread::current().id();
    let (mut harness, mut page) = Harness::start().await;
    adopt(&harness, &mut page, Descriptor::new(1)).await;
    harness.hold_prepare();
    page.schedule_prepare();
    harness.trace.event(Event::PrepareEntered(1)).await;
    drop(page);
    harness.trace.event(Event::IndicesDrained).await;
    assert!(
        harness.trace.roots_gone(),
        "Prepare cannot retain the Rows root"
    );
    assert!(
        harness.trace.rows_dropped(1) < 128,
        "running Prepare still owns a row"
    );
    assert!(
        !harness.trace.has(Event::Closed),
        "harness Pool lease remains alive"
    );
    harness.release_prepare();
    harness
        .trace
        .until(|events| {
            events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::Dropped {
                            kind: Kind::Row,
                            serial: 1,
                            ..
                        }
                    )
                })
                .count()
                == 128
        })
        .await;
    harness.finish().await;
    harness.trace.assert_off_ui(ui);
}

#[tokio::test(flavor = "current_thread")]
async fn spawn_refusal_creates_no_heavy_payload_or_inline_fallback() {
    let trace = Harness::refused_start().await;
    assert_eq!(trace.events(), [Event::Failed, Event::EmergencyCleanup]);
    assert!(trace.roots_gone());
}

#[tokio::test(flavor = "current_thread")]
async fn harness_unwind_releases_gates_without_counting_as_normal_finish() {
    let ui = thread::current().id();
    let (harness, page) = Harness::start().await;
    harness.hold_build();
    harness.submit(Descriptor::new(1));
    harness.trace.event(Event::Started(1)).await;
    let trace = std::sync::Arc::clone(&harness.trace);
    let answer = catch_unwind(AssertUnwindSafe(move || {
        let _harness = harness;
        let _page = page;
        panic!("injected test harness unwind");
    }));
    assert!(answer.is_err());
    trace.event(Event::Closed).await;
    assert!(trace.has(Event::EmergencyCleanup));
    assert!(trace.roots_gone());
    assert_eq!(trace.rows_dropped(1), 128);
    trace.assert_off_ui(ui);
    // Deliberately no Harness::finish or assertion of its normal barriers.
}

#[tokio::test(flavor = "current_thread")]
async fn matching_tags_from_another_owner_cannot_cross_pool_lifetimes() {
    let ui = thread::current().id();
    let (mut first, mut first_page) = Harness::start().await;
    let (mut second, mut second_page) = Harness::start().await;
    adopt(&first, &mut first_page, Descriptor::new(1)).await;
    adopt(&second, &mut second_page, Descriptor::new(1)).await;
    first.submit(Descriptor::new(2));
    first.result(2).await;
    let acquired = first_page.take().unwrap();
    assert!(
        !second_page.accept(acquired, Descriptor::new(2), false),
        "matching tags cannot replace the owning mailbox"
    );
    assert_eq!(second_page.tag(), Some(Descriptor::new(1)));
    drop(first_page);
    drop(second_page);
    first.finish().await;
    second.finish().await;
    first.trace.assert_off_ui(ui);
    second.trace.assert_off_ui(ui);
}
