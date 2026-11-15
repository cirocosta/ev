//! Opening a session puts its saved attachment chips back without
//! touching the disk on the UI thread: the file of an interrupted chip is
//! looked for on the attachment worker, and the box says so when a file
//! turns out to be gone.

use crate::common::{self, Rig, png};
use ev_desk::chrome::attach::State;
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_host::Event;

fn open(records: &Records, follows: usize) -> Rig {
    let (persist, restored) = Persist::open(records.clone()).expect("open");
    let (mut setup, firehose) = showcase::setup(common::calm(), follows);
    setup.persist = Some(persist);
    setup.restored = restored;
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig
}

#[test]
fn a_restore_looks_for_the_file_on_the_worker_and_reports_a_missing_one() {
    let dir = tempfile::tempdir().expect("dir");
    let files = tempfile::tempdir().expect("files");
    let records = Records::new(dir.path());
    let (kept, lost) = (files.path().join("kept.png"), files.path().join("lost.png"));
    std::fs::write(&kept, png(32, 32)).expect("kept");
    std::fs::write(&lost, png(32, 32)).expect("lost");
    {
        let mut rig = open(&records, 1);
        rig.send(Event::FilesDropped {
            position: (600.0, 700.0),
            paths: vec![kept.clone(), lost.clone()],
        });
        rig.settle("both failed", |desk| {
            desk.feed().is_some_and(|f| {
                let c = f.composer.attach.chips();
                c.len() == 2 && c.iter().all(|c| matches!(c.state, State::Failed(_)))
            })
        });
        rig.desk().shutdown();
    }
    std::fs::remove_file(&lost).expect("remove");
    let mut rig = open(&records, 0);
    // the answer settles every chip, and the box names the file that is gone
    rig.settle("the files were looked for", |desk| {
        desk.feed().is_some_and(|f| {
            let c = f.composer.attach.chips();
            c.len() == 2
                && c.iter().all(|c| matches!(c.state, State::Failed(_)))
                && f.composer
                    .notice()
                    .is_some_and(|n| n.contains("Select these files again"))
        })
    });
    let feed = rig.desk().feed().expect("feed");
    let chips = feed.composer.attach.chips();
    assert_eq!((chips[0].can_retry(), chips[1].can_retry()), (true, false));
    assert!(matches!(&chips[1].state, State::Failed(w) if w.contains("is gone")));
    // the files were looked for, and never on this (the UI) thread
    let here = std::thread::current().id();
    for path in [&kept, &lost] {
        let on = ev_desk::checked_on(path);
        assert!(!on.is_empty(), "{path:?} was never looked for");
        assert!(
            on.iter().all(|t| *t != here),
            "{path:?} was probed on the UI thread"
        );
    }
}
