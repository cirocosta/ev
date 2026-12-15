//! A real editing session through the draft editor's split: motions and
//! operators, a visual selection, search, undo and redo, and the clipboard
//! the scripted host holds, ended with `:wq`. The composer must hold
//! exactly the text the editing came to, and nothing was sent.

use crate::common;

use common::{Bus, Rig};
use ev_desk::document::Phase;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn session() -> (Rig, Bus) {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let journal = text.lines().take(10).collect::<Vec<_>>().join("\n");
    Rig::with_bus(&journal)
}

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned()
}

fn draft(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .and_then(|f| f.composer.draft.as_ref())
        .map(|d| d.host.editor().text())
        .expect("the draft editor is open")
}

/// Normal-mode keys, one press each.
fn keys(rig: &mut Rig, text: &str) {
    for c in text.chars() {
        let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
        rig.send(Event::Key(event));
        rig.pump();
    }
}

/// Waits until the search jumped to its `n`th match: the worker answers
/// off the UI thread, and a key typed before it would act on the old
/// cursor.
fn settled_on_match(rig: &mut Rig, n: usize) {
    rig.settle("the search jumped", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| d.host.editor().document().find().active() == Some(n))
    });
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn ctrl_r(rig: &mut Rig) {
    rig.key(Key::char('r'), Modifiers::CTRL, code::R);
}

fn clipboard(rig: &Rig) -> Option<String> {
    rig.script.host().clipboard.clone()
}

// one scenario, step by step: the steps share the editor's state
#[allow(clippy::too_many_lines)]
#[test]
fn editing_through_the_split_ends_in_the_composer_with_exactly_the_text() {
    let (mut rig, bus) = session();
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("one two three\nfour five six\nseven five nine\n");
    rig.cmd('l', code::L);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == Phase::Ready)
    });
    rig.pump();
    assert!(rig.desk().keyboard_in_draft());

    // an operator with a motion, and what it deleted goes to the clipboard
    keys(&mut rig, "dw");
    assert_eq!(
        draft(&mut rig),
        "two three\nfour five six\nseven five nine\n"
    );
    assert_eq!(clipboard(&rig).as_deref(), Some("one "));

    // change a word (ev-edit's grammar has no text objects: `ciw` is not
    // supported, `cw` is)
    keys(&mut rig, "wcw");
    rig.type_text("THREE");
    escape(&mut rig);
    assert_eq!(
        draft(&mut rig),
        "two THREE\nfour five six\nseven five nine\n"
    );

    // delete a line, then put it back below the next one
    keys(&mut rig, "jdd");
    assert_eq!(draft(&mut rig), "two THREE\nseven five nine\n");
    assert_eq!(clipboard(&rig).as_deref(), Some("four five six\n"));
    keys(&mut rig, "p");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour five six\n"
    );

    // a visual selection acts on exactly the selected word, and undo
    // brings it back
    keys(&mut rig, "gg0ved");
    assert_eq!(
        draft(&mut rig),
        " THREE\nseven five nine\nfour five six\n",
        "the selection was `two`"
    );
    keys(&mut rig, "u");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour five six\n"
    );

    // search finds the next match and `n` the one after it
    keys(&mut rig, "gg/five");
    rig.enter(false);
    settled_on_match(&mut rig, 0);
    keys(&mut rig, "x");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven ive nine\nfour five six\n",
        "the first match is on the second line"
    );
    keys(&mut rig, "u");
    keys(&mut rig, "n");
    settled_on_match(&mut rig, 1);
    keys(&mut rig, "x");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour ive six\n",
        "`n` moved to the match on the third line"
    );

    // undo and redo
    keys(&mut rig, "u");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour five six\n"
    );
    ctrl_r(&mut rig);
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour ive six\n"
    );

    // yank, then put what was yanked at the end of another line
    keys(&mut rig, "gg0vey");
    assert_eq!(clipboard(&rig).as_deref(), Some("two"));
    // the final newline ends the last line: there is no empty line
    // after it for `G` to land on
    keys(&mut rig, "G$p");
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour ive sixtwo\n"
    );
    // text another application put on the clipboard comes in with Cmd-V,
    // which reads the host's clipboard
    rig.script.host_mut().clipboard = Some("PASTED".to_owned());
    keys(&mut rig, "A");
    rig.cmd('v', code::V);
    escape(&mut rig);
    assert_eq!(
        draft(&mut rig),
        "two THREE\nseven five nine\nfour ive sixtwoPASTED\n"
    );

    // nothing reached the box before the save
    assert_eq!(
        composer_text(&mut rig),
        "one two three\nfour five six\nseven five nine\n"
    );
    let before = rig.desk().documents_consumed();
    keys(&mut rig, ":wq");
    rig.enter(false);
    rig.settle("the save is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(
        rig.desk().feed().unwrap().composer.draft.is_none(),
        "the editor closed"
    );
    assert_eq!(
        composer_text(&mut rig),
        "two THREE\nseven five nine\nfour ive sixtwoPASTED\n"
    );
    assert!(rig.desk().keyboard_in_composer());
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn changing_a_shell_draft_in_the_editor_requires_a_fresh_takeover() {
    use ev_live::Command;

    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let journal = text.lines().take(10).collect::<Vec<_>>().join("\n");
    let (mut rig, bus) = Rig::with_control(&journal, "terminal-1");
    rig.cmd('l', code::L);
    rig.type_text("!printf hi");
    rig.enter(false);
    assert!(rig.desk().feed().unwrap().composer.confirming());

    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft editor has the keyboard", |desk| {
        desk.keyboard_in_draft()
    });
    keys(&mut rig, "0i");
    rig.type_text(" ");
    escape(&mut rig);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    rig.settle("the saved message returned to the composer", |desk| {
        desk.keyboard_in_composer() && desk.feed().is_some_and(|f| f.composer.draft.is_none())
    });
    assert_eq!(composer_text(&mut rig), " !printf hi");

    rig.enter(false);
    let composer = &rig.desk().feed().unwrap().composer;
    assert!(composer.confirming(), "the first Enter must ask again");
    assert!(!composer.sending());
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);

    rig.enter(false);
    rig.settle("claim and message reached the source", |_| {
        bus.sent().len() >= 2
    });
    assert!(matches!(
        bus.sent().as_slice(),
        [Command::Claim, Command::PlanQueue { expected_planning: false, text, .. }] if text == " !printf hi"
    ));
}
