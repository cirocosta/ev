//! The page of a file the server will not give as text: the hint about
//! the viewer's limits is for the limits only.

use crate::common;

use common::{Rig, journal_titled};
use ev_live::{FileReadError, Unsupported};

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

fn refused(kind: Unsupported, message: &str) -> Rig {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("thing", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(
        0,
        Err(FileReadError::Unsupported {
            kind,
            message: message.into(),
        }),
    );
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    rig
}

#[test]
fn the_size_hint_shows_for_binary_and_oversized_files_only() {
    for kind in [
        Unsupported::Binary,
        Unsupported::Oversized,
        Unsupported::BinaryOrOversized,
    ] {
        let rig = refused(kind, "the server's words");
        assert!(says(&rig, "the server's file size limit"), "{kind:?}");
    }
    let rig = refused(
        Unsupported::Other,
        "file has unsupported special permissions",
    );
    assert!(says(&rig, "unsupported special permissions"));
    assert!(!says(&rig, "the server's file size limit"));
    assert!(!says(&rig, "Retry"), "nothing to retry");
}
