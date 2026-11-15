//! The images above the box survive a relaunch the way the old viewer's
//! did (`144c5067:crates/ev-view/src/session/local.rs:73`): a ready one is
//! ready again; one that did not finish comes back failed, with Retry
//! only when its file can still be read. The record never holds bytes.

use crate::common;

use common::{Rig, png};
use ev_desk::chrome::attach::State;
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_host::{Event, code};

fn chips(rig: &mut Rig) -> Vec<(String, State, bool)> {
    let feed = rig.desk().feed().expect("feed");
    feed.composer
        .attach
        .chips()
        .iter()
        .map(|c| (c.name.clone(), c.state.clone(), c.can_retry()))
        .collect()
}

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
fn chips_come_back_after_a_relaunch_and_only_a_readable_file_can_retry() {
    let dir = tempfile::tempdir().expect("dir");
    let files = tempfile::tempdir().expect("files");
    let records = Records::new(dir.path());
    let (kept, lost) = (files.path().join("kept.png"), files.path().join("lost.png"));
    std::fs::write(&kept, png(32, 32)).expect("kept");
    std::fs::write(&lost, png(32, 32)).expect("lost");
    {
        let mut rig = open(&records, 1);
        rig.cmd('l', code::L);
        // this world's source takes no images: what is sent fails, as a
        // chip that did not finish does
        let attachment = ev_protocol::Attachment {
            reference: "blob-9".into(),
            name: "done.png".into(),
            mime: "image/png".into(),
            size: 1234,
            ..ev_protocol::Attachment::default()
        };
        rig.desk()
            .stage_chips(&[("done.png", State::Ready(attachment.clone()), false)]);
        rig.send(Event::FilesDropped {
            position: (600.0, 700.0),
            paths: vec![kept.clone(), lost.clone()],
        });
        rig.script.host_mut().clipboard_image = Some(png(16, 16));
        rig.cmd('v', code::V);
        rig.settle("the others failed", |desk| {
            desk.feed().is_some_and(|f| {
                let c = f.composer.attach.chips();
                c.len() == 4 && c[1..].iter().all(|c| matches!(c.state, State::Failed(_)))
            })
        });
        rig.desk().shutdown();
    }
    // the file of one drop is gone when the viewer comes back
    std::fs::remove_file(&lost).expect("remove");
    let mut rig = open(&records, 0);
    // a file chip is Checking until the worker looks for its file
    rig.settle("the files were looked for", |desk| {
        desk.feed().is_some_and(|f| {
            f.composer
                .attach
                .chips()
                .iter()
                .all(|c| !matches!(c.state, State::Checking))
        })
    });
    let now = chips(&mut rig);
    let names: Vec<_> = now.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(names, ["done.png", "Screenshot 1", "kept.png", "lost.png"]);
    assert!(matches!(&now[0].1, State::Ready(a) if a.reference == "blob-9"));
    // failed, with what the old viewer said; retry only where there is a file
    assert!(
        matches!(&now[2].1, State::Failed(w) if w == "Upload interrupted. Retry it or remove it.")
    );
    assert_eq!(
        now.iter().map(|c| c.2).collect::<Vec<_>>(),
        [true, false, true, false]
    );
    let notice = rig
        .desk()
        .feed()
        .expect("feed")
        .composer
        .notice()
        .map(str::to_owned);
    // the answer for the lost file replaced the line made at restore
    assert!(notice.is_some_and(|n| n.starts_with("Uploads interrupted: lost.png.")));
    // the retry reads the file again: it prepares and uploads, and this
    // world's source refuses it, which changes the reason
    let id = rig.desk().feed().expect("feed").composer.attach.chips()[2].id;
    rig.desk().retry_attachment(id);
    rig.settle("the retry ended", |desk| {
        desk.feed().is_some_and(|f| {
            matches!(&f.composer.attach.chips()[2].state, State::Failed(w) if w.contains("takes no images"))
        })
    });
    // a ready chip rides in a message again from its attachment alone
    assert!(matches!(
        rig.desk().feed().expect("feed").composer.attach.chips()[0].state,
        State::Ready(_)
    ));
}
