//! The line a file opens on when it is opened again before it loaded.

use crate::common;

use common::{Rig, journal_titled};

#[test]
fn opening_a_file_at_another_line_while_it_loads_opens_on_the_newer_line() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 10);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    rig.desk().open_file("notes.txt", 80);
    assert_eq!(bus.file_calls().len(), 1, "one tab, one read");
    let text = "line\n".repeat(100);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok((&text, "v1")));
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    let tab = rig.desk().file_tabs().shown_tab().expect("the file");
    assert_eq!(tab.host.editor().document().line(), 79, "line 80, from 0");
}
