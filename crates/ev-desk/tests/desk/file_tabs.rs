//! A file opened from the Files tree: one tab per file, the load states,
//! and what a late answer does. The source answers a read or a save when
//! the test says so, so each state can be looked at while it lasts.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_live::FileReadError;

fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

fn click_at(rig: &mut Rig, rect: Rect) {
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

/// A rig whose Files tab lists `names`.
fn with_tree(names: &[&str]) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(names));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    (rig, bus)
}

/// Clicks the file `name` of the tree and waits for the window to ask
/// the source for it.
fn open(rig: &mut Rig, bus: &Bus, name: &str, asked: usize) {
    let node =
        common::views::tree_node(rig, name).unwrap_or_else(|| panic!("{name} is in the tree"));
    click_at(rig, node);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == asked);
}

/// Answers the read `n` and waits until the window consumed the answer.
fn answer(rig: &mut Rig, bus: &Bus, n: usize, text: &str, version: &str) {
    let before = rig.desk().documents_consumed();
    bus.answer_read(n, Ok((text, version)));
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

fn shown_text(rig: &mut Rig) -> Option<String> {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().text())
}

#[test]
fn staged_file_poses_do_not_request_a_read() {
    use ev_desk::file_tabs::Staged;

    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    for pose in [
        Staged::Normal,
        Staged::Insert,
        Staged::Conflict,
        Staged::Find,
        Staged::Binary,
    ] {
        rig.desk().stage_file("./notes.txt", "hello 40\n", pose);
        rig.pump();
        assert_eq!(bus.file_calls().len(), 0, "{pose:?} must not read");
        assert_eq!(rig.desk().file_tabs().len(), 1);
        match pose {
            Staged::Normal | Staged::Find => {
                assert_eq!(shown_text(&mut rig).as_deref(), Some("hello 40\n"));
            }
            Staged::Insert | Staged::Conflict => {
                assert_eq!(
                    shown_text(&mut rig).as_deref(),
                    Some("// reviewed\nhello 40\n")
                );
            }
            Staged::Binary => assert!(says(&rig, "file must contain UTF-8 text")),
        }
    }
}

#[test]
fn a_click_on_a_file_of_the_tree_opens_it_in_a_tab() {
    let (mut rig, bus) = with_tree(&["notes.txt"]);
    open(&mut rig, &bus, "notes.txt", 1);
    assert_eq!(bus.file_calls(), [("notes.txt".to_owned(), None)]);
    // while the read is out the tab says so and holds no text
    assert_eq!(rig.desk().file_tabs().len(), 1);
    assert!(says(&rig, "Loading notes.txt"), "the load state");
    answer(&mut rig, &bus, 0, "hello\nworld\n", "v1");
    assert_eq!(shown_text(&mut rig).as_deref(), Some("hello\nworld\n"));
    assert!(!says(&rig, "Loading notes.txt"));
    // the strip has the session's tab and the file's
    assert!(
        node_from(&rig, "notes.txt", 0.0).is_some(),
        "the file's tab"
    );
}

#[test]
fn a_second_open_of_the_same_file_shows_its_tab() {
    let (mut rig, bus) = with_tree(&["notes.txt"]);
    open(&mut rig, &bus, "notes.txt", 1);
    answer(&mut rig, &bus, 0, "hello\n", "v1");
    // back to the session, then the tree again
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown.is_none(), "the session shows");
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    let node = common::views::tree_node(&rig, "notes.txt").expect("the file in the tree");
    click_at(&mut rig, node);
    rig.pump();
    assert_eq!(rig.desk().file_tabs().len(), 1, "one tab per file");
    assert!(rig.desk().file_tabs().shown.is_some());
    assert_eq!(bus.file_calls().len(), 1, "it was not read again");
}

#[test]
fn a_failed_load_says_why_and_retry_asks_again() {
    let (mut rig, bus) = with_tree(&["notes.txt"]);
    open(&mut rig, &bus, "notes.txt", 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(
        0,
        Err(FileReadError::Failed(ev_live::RequestError::new(
            "connection reset",
        ))),
    );
    rig.settle("the failure is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(says(&rig, "connection reset"), "the reason");
    let retry = node_from(&rig, "Retry", 0.0).expect("a retry");
    click_at(&mut rig, retry);
    rig.settle("it is asked again", |_| bus.file_calls().len() == 2);
    answer(&mut rig, &bus, 1, "ok\n", "v1");
    assert_eq!(shown_text(&mut rig).as_deref(), Some("ok\n"));
}

#[test]
fn a_binary_or_oversized_file_says_so_and_offers_no_retry() {
    let (mut rig, bus) = with_tree(&["image.bin"]);
    open(&mut rig, &bus, "image.bin", 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(
        0,
        Err(FileReadError::Unsupported {
            kind: ev_live::Unsupported::BinaryOrOversized,
            message: "file must be UTF-8 text of at most 1 MB".into(),
        }),
    );
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(says(&rig, "at most 1 MB"));
    assert!(node_from(&rig, "Retry", 0.0).is_none(), "nothing to retry");
}

#[test]
fn an_absolute_path_stays_absolute_and_is_not_the_relative_one() {
    let (mut rig, bus) = with_tree(&[]);
    rig.desk().open_file("/tmp/x.txt", 0);
    rig.settle("the first is asked for", |_| bus.file_calls().len() == 1);
    rig.desk().open_file("tmp/x.txt", 0);
    rig.settle("the second is asked for", |_| bus.file_calls().len() == 2);
    let paths: Vec<_> = bus.file_calls().into_iter().map(|(path, _)| path).collect();
    assert_eq!(paths, ["/tmp/x.txt", "tmp/x.txt"], "sent as spelled");
    assert_eq!(rig.desk().file_tabs().len(), 2, "two files, two tabs");
    // each spelling finds its own tab again
    rig.desk().open_file("/tmp/x.txt", 0);
    rig.desk().open_file("./tmp//x.txt", 0);
    assert_eq!(rig.desk().file_tabs().len(), 2);
    assert_eq!(bus.file_calls().len(), 2, "no read again");
}

#[test]
fn split_panes_move_and_merge_a_dirty_file_without_reloading_it() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_host::{Key, Modifiers, code};
    let (mut rig, bus) = with_tree(&["notes.txt"]);
    open(&mut rig, &bus, "notes.txt", 1);
    answer(&mut rig, &bus, 0, "original\n", "v1");
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("draft ");
    let serial = rig.desk().file_tabs().shown.unwrap();
    let text = shown_text(&mut rig).unwrap();
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    assert_eq!(rig.desk().file_tabs().shown, Some(serial));
    assert_eq!(shown_text(&mut rig), Some(text));
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
    assert_eq!(bus.file_calls().len(), 1, "moves do not reopen the file");
    assert_eq!(rig.desk().panes().panes().len(), 1);
}

/// Each tab's close button whose glyph is not drawn, as its rectangle:
/// a glyph counts when its center lies in the button and in its clip.
#[allow(clippy::float_cmp)] // an all-zero clip is the unclipped one, exactly
fn bare_close_buttons(rig: &Rig) -> Vec<Rect> {
    let geometry = rig.script.handler().geometry();
    let buttons = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.role() == ev_ui::Role::Button && n.label() == "Close Tab")
        .map(|n| n.rect().intersect(n.clip()))
        .filter(|rect| !rect.is_empty())
        .collect::<Vec<_>>();
    let glyphs = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(instance, _)| instance.glyph_slot().is_some())
        .map(|(instance, slot)| {
            let center = ev_draw::geom::Point::new(
                instance.rect[0] + slot.offset[0] + instance.rect[2] / 2.0,
                instance.rect[1] + slot.offset[1] + instance.rect[3] / 2.0,
            );
            let clip = slot.clip;
            let seen =
                clip == [0.0; 4] || Rect::new(clip[0], clip[1], clip[2], clip[3]).contains(center);
            (center, seen)
        })
        .collect::<Vec<_>>();
    buttons
        .into_iter()
        .filter(|b| !glyphs.iter().any(|&(c, seen)| seen && b.contains(c)))
        .collect()
}

#[test]
fn a_file_tab_beside_the_files_view_draws_its_close_glyph() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, bus) = with_tree(&["notes.txt"]);
    open(&mut rig, &bus, "notes.txt", 1);
    answer(&mut rig, &bus, 0, "original\n", "v1");
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    rig.pump();
    assert!(
        rig.desk().panes().panes().len() > 1,
        "the file has a pane of its own"
    );
    // the file's own tab, in the pane after the files view, and its x
    let geometry = rig.script.handler().geometry();
    let nodes: Vec<_> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .collect();
    let tab = nodes
        .iter()
        .find(|n| n.role() == ev_ui::Role::Tab && n.label().contains("notes.txt"))
        .expect("the file's tab")
        .rect();
    let close = nodes
        .iter()
        .find(|n| {
            n.role() == ev_ui::Role::Button
                && n.label() == "Close Tab"
                && tab.contains(ev_draw::geom::Point::new(
                    n.rect().x + n.rect().w / 2.0,
                    n.rect().y + n.rect().h / 2.0,
                ))
        })
        .expect("the file tab's close button")
        .rect();
    let bare = bare_close_buttons(&rig);
    assert!(!bare.contains(&close), "the file tab draws its x");
    assert_eq!(
        bare,
        [] as [Rect; 0],
        "every shown close button draws its x"
    );
}
