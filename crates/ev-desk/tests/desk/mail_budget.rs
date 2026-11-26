use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_desk::document::{Answer, Loaded};
use ev_desk::wiring::Mail;
use ev_host::Waker;

use crate::common::{Rig, journal_titled};

fn prepared(files: usize) -> Rig {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Mail fixture", &[("hi", "hello")]));
    for n in 0..files {
        rig.desk().open_file(&format!("file-{n}.txt"), 0);
    }
    rig.settle("file reads are held", |_| bus.file_calls().len() == files);
    rig.desk().activate_tab(0);
    rig.pump();
    assert_eq!(rig.desk().file_tabs().len(), files);
    rig
}

fn enqueue(rig: &mut Rig, documents: usize, cheap: usize) {
    let tickets: Vec<_> = rig
        .desk()
        .file_tabs()
        .iter()
        .take(documents)
        .map(|tab| (tab.serial, tab.host.newest_ticket()))
        .collect();
    // stage replies at the worker/UI boundary, with real pending tickets,
    // so the timed frame never waits for a transport thread to enqueue them
    let quiet = Waker::new(Arc::default(), Arc::new(|| {}));
    let inbox = rig.desk().inbox();
    for (serial, ticket) in tickets {
        let text = "0123456789abcdef0123456789abcde\n".repeat(32_768);
        assert_eq!(text.len(), 1 << 20);
        inbox.push(
            Mail::Document(
                serial,
                ticket,
                Answer::Loaded(Ok(Loaded {
                    text,
                    version: Some("loaded".into()),
                    head: None,
                })),
            ),
            &quiet,
        );
    }
    for _ in 0..cheap {
        inbox.push(Mail::HomeRouteMoved, &quiet);
    }
    // trailing ordinary result and the real coalesced host wake
    rig.desk().pose_labels_mail(None, 0, Some("tail"));
}

#[test]
fn ordinary_burst_yields_and_keeps_the_trailing_result() {
    let mut rig = prepared(1);
    enqueue(&mut rig, 1, 128);
    assert!(rig.script.wake_pending());
    assert!(rig.script.frame(rig.window));
    assert_eq!(rig.desk().documents_consumed(), 1);
    assert_eq!(
        rig.desk()
            .file_tabs()
            .iter()
            .next()
            .unwrap()
            .host
            .editor()
            .files
            .version
            .as_deref(),
        Some("loaded")
    );
    assert!(rig.desk().mail_waiting(), "ordinary mail must yield too");
    assert_eq!(rig.script.host().clipboard, None);
    assert!(
        rig.script.wake_pending(),
        "backlog schedules a continuation"
    );
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("tail"));
    assert!(!rig.desk().mail_waiting());
    assert_eq!(rig.pump(), 0);
}

// Compare the identical fixture on base and patch using --release.
#[test]
#[ignore = "release headless timing fixture"]
fn completion_frame_wall_time() {
    for documents in [0, 1, 8] {
        let mut first = Vec::new();
        let mut peak = Vec::new();
        let mut total = Vec::new();
        let mut turns = Vec::new();
        for _ in 0..33 {
            let mut rig = prepared(8);
            enqueue(&mut rig, documents, 0);
            let mut times = Vec::new();
            while rig.desk().mail_waiting() {
                assert!(times.len() < 64, "mail failed to drain");
                // time wake dispatch and frame separately: the wake pump
                // is not part of frame-side completion adoption
                assert!(rig.script.wake_pending());
                let start = Instant::now();
                let drawn = rig.script.frame(rig.window);
                times.push(start.elapsed());
                assert!(drawn);
            }
            assert_eq!(rig.desk().documents_consumed(), documents as u64);
            assert!(
                rig.desk()
                    .file_tabs()
                    .iter()
                    .take(documents)
                    .all(|tab| { tab.host.editor().files.version.as_deref() == Some("loaded") })
            );
            assert_eq!(rig.script.host().clipboard.as_deref(), Some("tail"));
            rig.pump();
            assert_eq!(rig.pump(), 0);
            first.push(times[0]);
            peak.push(*times.iter().max().unwrap());
            total.push(times.iter().sum());
            turns.push(times.len());
        }
        let report = |samples: &mut [Duration]| {
            samples.sort_unstable();
            let at = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1].as_secs_f64() * 1e3;
            (at(50), at(95))
        };
        println!(
            "documents={documents}: first p50/p95 ms={:.3?}, peak p50/p95 ms={:.3?}, total p50/p95 ms={:.3?}, frames={}..={}",
            report(&mut first),
            report(&mut peak),
            report(&mut total),
            turns.iter().min().unwrap(),
            turns.iter().max().unwrap(),
        );
    }
}
