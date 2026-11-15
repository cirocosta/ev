//! A copied image reaches the widget that asked for it, once, only while
//! that widget has the keyboard, and only when the clipboard has no text.

use crate::common;

use std::cell::RefCell;
use std::rc::Rc;

use common::Rig;
use common::events::{key_char, pointer_down, pointer_up};
use common::field::{FIELD, style};
use ev_host::Modifiers;
use ev_ui::{TextFieldState, Ui};

type Seen = Rc<RefCell<Vec<ev_host::ClipboardImage>>>;

/// A window with a text field that takes pasted images and notes them.
fn rig(seen: &Seen) -> Rig {
    let seen = Rc::clone(seen);
    let mut state = TextFieldState::default();
    Rig::new(300.0, 100.0, 1.0, move |ui: &mut Ui| {
        ui.text_field(FIELD, &mut state, "", &style());
        ui.accept_pasted_image(FIELD);
        if let Some(image) = ui.take_pasted_image() {
            seen.borrow_mut().push(image);
        }
    })
}

fn images(seen: &Seen) -> Vec<Vec<u8>> {
    seen.borrow()
        .iter()
        .map(ev_host::ClipboardImage::to_vec)
        .collect()
}

fn focus(rig: &mut Rig) {
    rig.send(pointer_down(20.0, 10.0));
    rig.send(pointer_up(20.0, 10.0));
    rig.settle();
}

#[test]
fn a_pasted_image_is_taken_once_and_not_kept_for_later_frames() {
    let seen: Seen = Rc::default();
    let mut rig = rig(&seen);
    focus(&mut rig);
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
    focus(&mut rig);
    rig.script.host_mut().clipboard_image = Some(vec![1]);
    rig.script.host_mut().clipboard = Some("words".into());
    rig.send(key_char('v', Modifiers::META));
    rig.settle();
    assert_eq!(images(&seen).len(), 0);
    assert_eq!(rig.script.host().clipboard_image_reads, 0, "never read");
}

#[test]
fn the_image_is_not_read_while_the_widget_has_no_keyboard() {
    let seen: Seen = Rc::default();
    let mut rig = rig(&seen);
    rig.settle();
    rig.script.host_mut().clipboard_image = Some(vec![5]);
    rig.send(key_char('v', Modifiers::META));
    rig.settle();
    assert_eq!(images(&seen).len(), 0);
}
