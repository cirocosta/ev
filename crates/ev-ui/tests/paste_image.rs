//! A copied image reaches the frame that handles the paste shortcut, once,
//! and only when the clipboard has no text.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::Rig;
use common::events::key_char;
use ev_host::Modifiers;
use ev_ui::Ui;

type Seen = Rc<RefCell<Vec<Option<ev_host::ClipboardImage>>>>;

fn rig(seen: &Seen) -> Rig {
    let seen = Rc::clone(seen);
    Rig::new(200.0, 100.0, 1.0, move |ui: &mut Ui| {
        seen.borrow_mut().push(ui.take_pasted_image());
    })
}

fn images(seen: &Seen) -> Vec<Vec<u8>> {
    seen.borrow()
        .iter()
        .flatten()
        .map(ev_host::ClipboardImage::to_vec)
        .collect()
}

#[test]
fn a_pasted_image_is_taken_once_and_not_kept_for_later_frames() {
    let seen: Seen = Rc::default();
    let mut rig = rig(&seen);
    rig.settle();
    assert_eq!(images(&seen).len(), 0, "nothing was pasted yet");
    rig.script.host_mut().clipboard_image = Some(vec![9, 8, 7]);
    rig.send(key_char('v', Modifiers::META));
    rig.settle();
    assert_eq!(images(&seen), vec![vec![9, 8, 7]]);
    // another frame, with no paste: the image is gone
    rig.send(key_char('a', Modifiers::NONE));
    rig.settle();
    assert_eq!(images(&seen).len(), 1);
}

#[test]
fn text_on_the_clipboard_wins_over_an_image() {
    let seen: Seen = Rc::default();
    let mut rig = rig(&seen);
    rig.settle();
    rig.script.host_mut().clipboard_image = Some(vec![1]);
    rig.script.host_mut().clipboard = Some("words".into());
    rig.send(key_char('v', Modifiers::META));
    rig.settle();
    assert_eq!(images(&seen).len(), 0);
}
