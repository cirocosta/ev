//! Cached logical input claims coexist with the underlay's visual suppression.

use ev_draw::geom::Rect;
use ev_host::{Host, Key, TextInput};
use ev_ui::Id;

use crate::common::events;
use crate::logical_flow_support::*;

struct Owner {
    input: TextInput,
    ends: u32,
    secure: (u32, u32),
}

fn suppressed() -> (Window, Owner) {
    let mut w = Window::new(16_777_216.5, 2.0);
    let app = w.script.handler_mut().app_mut();
    app.input.set_secret(true);
    app.wants_tabs = true;
    w.frame();
    w.focus();
    w.send(events::compose("marked", (6, 6), None));
    w.script.handler_mut().app_mut().cache = true;
    w.frame();
    assert!(w.script.handler().app().drawn_caret.is_some());
    let window = w.script.window(w.id).unwrap();
    let secure = w.script.host().secure_input();
    let owner = Owner {
        input: window.text_input().unwrap().clone(),
        ends: window.composition_ends(),
        secure: (secure.enables(), secure.disables()),
    };
    let app = w.script.handler_mut().app_mut();
    app.suppress_field = true;
    app.cache_key += 1;
    w.frame();
    assert_eq!(
        w.script.handler().stats().nodes_cached,
        0,
        "first use the uncached suppression path"
    );
    assert!(w.script.handler().app().drawn_caret.is_none());
    assert!(
        !w.script.host().timers().is_empty(),
        "the previously armed timer is still pending"
    );
    (w, owner)
}

fn assert_owner(w: &Window, owner: &Owner) {
    let app = w.script.handler().app();
    assert_eq!(
        app.focused,
        Some(Id::within(Id::within(PAGE, MIDDLE), FIELD))
    );
    assert_eq!(app.input.text(), "marked");
    assert_eq!(app.input.selection(), (6, 6));
    assert_eq!(app.input.composition(), Some((0, 6)));
    let window = w.script.window(w.id).unwrap();
    assert_eq!(window.text_input(), Some(&owner.input));
    assert_eq!(window.composition_ends(), owner.ends);
    let secure = w.script.host().secure_input();
    assert!(secure.active());
    assert_eq!((secure.enables(), secure.disables()), owner.secure);
}

fn fire_next_timer(w: &mut Window) {
    let (at, _) = w
        .script
        .host()
        .timers()
        .first()
        .copied()
        .expect("one pending blink deadline");
    w.script.advance(at.since(w.script.host().now()));
    assert!(w.script.frame(w.id));
}

#[test]
fn copied_suppressed_logical_field_keeps_ime_secure_and_tab_owner_without_caret() {
    let (mut w, owner) = suppressed();
    for _ in 0..2 {
        w.frame();
        assert!(w.script.handler().stats().nodes_cached > 0);
        assert_owner(&w, &owner);
        assert!(
            w.script.handler().app().drawn_caret.is_none(),
            "a copied underlay must not reactivate its caret"
        );
    }
    w.send(events::key_down(Key::Tab));
    assert_owner(&w, &owner);
    assert!(w.script.handler().app().drawn_caret.is_none());
    // the queued key was discarded, not routed as focus navigation
    w.script.handler_mut().app_mut().suppress_field = false;
    w.frame();
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert_owner(&w, &owner);
    assert!(w.script.handler().app().drawn_caret.is_some());
}

#[test]
fn suppressed_copies_do_not_rearm_blink_and_unsuppressed_copy_resumes_it() {
    let (mut w, owner) = suppressed();
    for _ in 0..2 {
        w.frame();
        assert!(w.script.handler().stats().nodes_cached > 0);
        assert_owner(&w, &owner);
    }
    // suppression does not cancel the timer the active field armed earlier
    fire_next_timer(&mut w);
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert_owner(&w, &owner);
    assert!(w.script.handler().app().drawn_caret.is_none());
    assert!(
        w.script.host().timers().is_empty(),
        "suppressed copies must not schedule another blink"
    );
    w.script.advance(std::time::Duration::from_secs(2));
    assert!(
        !w.script.frame(w.id),
        "there is no recurring underlay blink frame"
    );
    w.script.handler_mut().app_mut().suppress_field = false;
    w.frame();
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert_owner(&w, &owner);
    assert!(
        !w.script.host().timers().is_empty(),
        "an unsuppressed copy resumes its caret deadline"
    );
    fire_next_timer(&mut w);
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert_owner(&w, &owner);
    let rect = w.script.window(w.id).unwrap().text_input().unwrap().rect;
    assert_eq!(
        w.script.handler().app().drawn_caret,
        Some(Rect::new(rect.x, rect.y, rect.width, rect.height))
    );
    assert!(!w.script.frame(w.id));
}
