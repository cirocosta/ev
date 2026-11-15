//! An open request from a second launch (`ev view open ID`) is looked up
//! in the directory at once. The lookup of a session nobody lists yet is
//! repeated at most once a second while it waits; a new request does not
//! wait for that pace.

use crate::common;

use common::{Rig, calm, key_of};
use ev_desk::instance::Request;
use ev_desk::wiring::Mail;
use ev_host::Host;

#[test]
fn an_open_request_is_looked_up_at_once_not_at_the_next_scan() {
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    let first = key_of(&rig, 3);
    inbox.push(
        Mail::Request(Request::Open {
            session: first.id.to_string(),
        }),
        &waker,
    );
    rig.settle("the first session opened", |desk| {
        desk.active_key() == Some(&first)
    });
    // the scripted clock moves only with frames: a lookup paced to the
    // next second after the first one would never come
    let asked = rig.script.host().now();
    let second = key_of(&rig, 7);
    inbox.push(
        Mail::Request(Request::Open {
            session: second.id.to_string(),
        }),
        &waker,
    );
    rig.settle("the second session opened", |desk| {
        desk.active_key() == Some(&second)
    });
    let waited = rig.script.host().now().since(asked);
    assert!(
        waited < std::time::Duration::from_millis(500),
        "the second request waited {waited:?} of the window's clock"
    );
}

#[test]
fn a_session_found_for_a_request_is_not_opened_again_by_the_next() {
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    let first = key_of(&rig, 3);
    inbox.push(
        Mail::Request(Request::Open {
            session: first.id.to_string(),
        }),
        &waker,
    );
    rig.settle("the first session opened", |desk| {
        desk.active_key() == Some(&first)
    });
    // the reader closes it; the next request looks the directory up at
    // once, and must not find the first one still wanted
    rig.desk().close_tab(0);
    rig.pump();
    let second = key_of(&rig, 7);
    inbox.push(
        Mail::Request(Request::Open {
            session: second.id.to_string(),
        }),
        &waker,
    );
    rig.settle("the second session opened", |desk| {
        desk.active_key() == Some(&second)
    });
    rig.pump();
    assert_eq!(
        rig.desk().tabs().len(),
        1,
        "only the second session is open"
    );
}
