//! "Recalled in this session" is part of a fact's quiet second line: it
//! reads in the faint ink like the rest of the line, and shows that it
//! jumps (the link's ink, underlined) only under the pointer.

use crate::common;
use crate::memory_rig::{self, Store, fact};

use common::Rig;
use common::ink::all_in;
use ev_desk::theme::role;
use ev_draw::geom::Rect;
use ev_protocol::LEVEL_SESSION;

const RECALLED: &str = "Recalled in this session";

fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().y >= 40.0)
        .map(|n| n.rect())
}

fn point(rig: &mut Rig, (x, y): (f32, f32)) {
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (x, y),
    )));
    rig.pump();
}

#[test]
fn recalled_in_this_session_is_faint_until_the_pointer_is_on_it() {
    let text = "A recalled fact.";
    let (mut rig, _server) = memory_rig::details_with(
        Store {
            facts: vec![fact("m1", LEVEL_SESSION, text)],
            ..Store::default()
        },
        &memory_rig::recalling(&[("m1", LEVEL_SESSION, text)]),
    );
    let link = node(&rig, RECALLED).expect("the words");
    assert!(
        all_in(&rig, link, role::TEXT_3),
        "at rest the words are the note's faint ink"
    );
    point(&mut rig, (link.x + link.w / 2.0, link.y + link.h / 2.0));
    let link = node(&rig, RECALLED).expect("the words");
    assert!(
        all_in(&rig, link, role::BLUE),
        "under the pointer they are the link's ink"
    );
    point(&mut rig, (link.x + link.w + 200.0, link.y - 200.0));
    let link = node(&rig, RECALLED).expect("the words");
    assert!(all_in(&rig, link, role::TEXT_3), "and faint again after");
}
