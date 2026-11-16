//! real recovery hits, held provider answers and retained navigation/drafts.

use crate::common::{
    Rig, ink,
    rest::assert_rests,
    screen,
    settings_recovery::{A, B, Harness, reply},
};
use ev_desk::{feed::hit::Hit, settings::Tab};
use ev_host::{Event, Scroll, ScrollUnit};
use ev_live::ProviderError;

fn painted(rig: &Rig, label: &str) -> bool {
    rig.script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label() == label)
        .is_some_and(|n| !ink::glyphs_in(rig, n.rect()).is_empty())
}

fn field(rig: &mut Rig, label: &str) -> ev_draw::geom::Rect {
    for _ in 0..30 {
        let g = rig.script.handler().geometry();
        let caption = g
            .iter()
            .find(|n| n.label() == label)
            .expect("field caption");
        let mut scope = caption.parent();
        let rect = loop {
            let parent = scope.expect("caption's input scope");
            if let Some(input) = g.iter().find(|n| {
                if n.role() != ev_ui::Role::TextField {
                    return false;
                }
                let mut ancestor = n.parent();
                while let Some(at) = ancestor {
                    if at == parent {
                        return true;
                    }
                    ancestor = g.node(at).and_then(|n| n.parent());
                }
                false
            }) {
                break input.rect();
            }
            scope = g.node(parent).and_then(|n| n.parent());
        };
        let footer = rig.rect_of("Discard edits").map_or(780.0, |r| r.1 - 8.0);
        if rect.y >= 75.0 && rect.y + rect.h <= footer {
            return rect;
        }
        let dy = if rect.y < 75.0 { 250.0 } else { -250.0 };
        rig.send(Event::Scroll(
            Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((800.0, 400.0)),
        ));
        rig.pump();
    }
    panic!("input not visible");
}

fn selected(h: &mut Harness, id: &str) {
    let rect = field(&mut h.rig, "Name");
    h.rig.click(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    let text = &h
        .rig
        .script
        .window(h.rig.window)
        .expect("window")
        .text_input()
        .expect("name input")
        .text;
    assert_eq!(text, &format!("Choice {id}"));
}

fn finish(h: &mut Harness, ids: &[&str]) -> String {
    let read = h.next();
    let machine = read.machine.to_string();
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(ids))).expect("held read");
    h.consumed(before);
    machine
}

#[test]
fn nested_gamma_recovery_selects_the_id_after_reordered_load_and_reuses_its_cache() {
    let mut h = Harness::new(true);
    h.open_children();
    h.click(Some("gamma"), A);
    assert_eq!(h.rig.desk().settings_tab(), Tab::Providers);
    assert_eq!(finish(&mut h, &[B, A]), "gamma");
    selected(&mut h, A);
    h.click(Some("gamma"), B);
    selected(&mut h, B);
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "matching loaded provider reused");
}

#[test]
fn a_later_target_on_the_same_owned_read_uses_the_same_ticket_and_the_latest_id() {
    let mut h = Harness::new(false);
    let id = h.credential(Some("alpha"), B);
    screen::reveal(&mut h.rig, id);
    let (x, y) = screen::hit_point(&mut h.rig, id, Hit::OpenSettings).expect("B hit");
    let hit = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .hit(ev_draw::geom::Point::new(x, y))
        .expect("B presented");
    h.click(Some("alpha"), A);
    h.rig
        .desk()
        .feed_click(&ev_ui::Click { hit, double: false });
    h.rig.nudge();
    assert_eq!(h.reads(), 1);
    assert_eq!(finish(&mut h, &[A, B]), "alpha");
    selected(&mut h, B);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "latest same-read target selected");
}

#[test]
fn a_late_answer_does_not_reopen_or_select_after_close_reopen_non_ops_hide_or_manual_tab() {
    for mode in 0..4 {
        let mut h = Harness::new(false);
        h.click(Some("alpha"), A);
        let read = h.next();
        match mode {
            0 => h.rig.desk().set_settings_open(false),
            1 => {
                h.rig.desk().set_settings_open(false);
                h.rig.desk().set_settings_open(true);
            }
            2 => {
                h.rig.desk().show_details();
                h.rig.desk().set_settings_open(true);
            }
            _ => h.rig.desk().set_settings_tab(Tab::General),
        }
        h.rig.nudge();
        let before = h.rig.desk().settings_consumed();
        read.release.send(Ok(reply(&[B, A]))).expect("read");
        h.consumed(before);
        assert_eq!(h.rig.desk().settings_open(), mode != 0);
        if mode == 3 {
            assert_eq!(h.rig.desk().settings_tab(), Tab::General);
        } else if mode != 0 {
            assert!(!painted(&h.rig, "Connection details"));
        }
        assert_eq!(h.reads(), 1);
        assert_eq!(h.effects(), 0);
        assert_rests(&mut h.rig, "late read cannot resurrect recovery");
    }
}

#[test]
fn busy_refusal_stays_visible_on_general_after_the_unrelated_read_answers() {
    let mut h = Harness::new(false);
    h.rig.desk().set_settings_open(true);
    h.rig.desk().set_settings_tab(Tab::Providers);
    h.rig.nudge();
    let read = h.next();
    h.rig.desk().set_settings_tab(Tab::General);
    h.click(Some("alpha"), A);
    let notice = "Provider settings are busy. Wait for the current request before opening another connection.";
    assert_eq!(h.rig.desk().settings_tab(), Tab::General);
    assert!(painted(&h.rig, notice));
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(&[A, B]))).expect("read");
    h.consumed(before);
    assert_eq!(h.rig.desk().settings_tab(), Tab::General);
    assert!(painted(&h.rig, notice));
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "unrelated answer keeps refusal notice");
}

#[test]
fn absent_origins_machines_connections_and_failed_reads_clear_without_fallback_or_retry() {
    for (machine, listed_all, notice) in [
        (
            "",
            true,
            "Cannot open connection settings: the originating machine is unknown.",
        ),
        (
            "outside",
            false,
            "Cannot open connection settings: that machine is not available.",
        ),
    ] {
        let mut h = Harness::with_machine(false, machine, listed_all);
        h.click((!machine.is_empty()).then_some(machine), A);
        assert_eq!(h.reads(), 0);
        assert!(painted(&h.rig, notice));
        assert_rests(&mut h.rig, "unknown origin/machine refused without reads");
    }
    for failed in [false, true] {
        let mut h = Harness::new(false);
        h.click(Some("alpha"), A);
        let r = h.next();
        let before = h.rig.desk().settings_consumed();
        r.release
            .send(if failed {
                Err(ProviderError::new("synthetic refusal"))
            } else {
                Ok(reply(&[B]))
            })
            .expect("read");
        h.consumed(before);
        assert!(painted(
            &h.rig,
            if failed {
                "Could not read this machine's provider settings. No connection was selected."
            } else {
                "That connection is not in this machine's current settings."
            }
        ));
        h.rig.desk().set_settings_open(false);
        h.rig.desk().set_settings_open(true);
        h.rig.nudge();
        assert!(!painted(&h.rig, "Connection details"));
        assert_eq!(h.reads(), 1);
        assert_eq!(h.effects(), 0);
        assert_rests(&mut h.rig, "failed reveal stays cleared");
    }
}

#[test]
fn an_unknown_origin_on_an_unloaded_providers_tab_never_falls_back_to_the_parent_machine() {
    let mut h = Harness::with_machine(false, "", true);
    h.rig.desk().set_settings_tab(Tab::Providers);
    h.click(None, A);
    assert_eq!(h.rig.desk().settings_tab(), Tab::Providers);
    assert!(painted(
        &h.rig,
        "Cannot open connection settings: the originating machine is unknown."
    ));
    assert!(
        !h.rig.desk().providers_busy(),
        "no fallback read was started"
    );
    assert_eq!(h.reads(), 0);
    assert_eq!(h.effects(), 0);
    assert_rests(
        &mut h.rig,
        "unknown origin cannot start a default-machine read",
    );
}

#[test]
fn a_typed_key_and_undo_are_preserved_for_the_same_target_and_refuse_another() {
    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    finish(&mut h, &[A, B]);
    for _ in 0..30 {
        let (_, y, _, height) = h.rig.rect_of("Paste a key").expect("key input");
        if y >= 75.0 && y + height < 700.0 {
            break;
        }
        h.rig.send(Event::Scroll(
            Scroll::new((0.0, -200.0), ScrollUnit::Pixels).with_position((800.0, 400.0)),
        ));
        h.rig.pump();
    }
    h.rig.click_label("Paste a key");
    h.rig.type_text("synthetic-not-a-secret");
    let before = h.rig.desk().providers_key();
    assert!(
        before.0 > 0 && before.1 > 0,
        "typed key character/history counts: {before:?}"
    );
    h.click(Some("alpha"), A);
    assert_eq!(h.rig.desk().providers_key(), before);
    h.click(Some("alpha"), B);
    assert_eq!(h.rig.desk().providers_key(), before);
    assert!(painted(
        &h.rig,
        "Keep or clear the typed key before selecting another connection."
    ));
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "key/history kept with visible refusal");
}

#[test]
fn a_retained_old_chunk_cannot_read_settings_for_an_unseen_replay_target() {
    let mut h = Harness::new(false);
    let id = h.credential(Some("alpha"), A);
    screen::reveal(&mut h.rig, id);
    let (x, y) = screen::hit_point(&mut h.rig, id, Hit::OpenSettings).expect("hit");
    let click = ev_ui::Click {
        hit: h
            .rig
            .desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .hit(ev_draw::geom::Point::new(x, y))
            .expect("shown hit"),
        double: false,
    };
    let old = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .row(click.hit.index)
        .expect("row")
        .rev;
    h.rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .set_budget(std::time::Duration::ZERO, std::time::Duration::ZERO);
    h.replace_before_paint("unseen-changed-connection");
    h.rig.send(Event::Visibility(true));
    assert!(h.rig.script.frame(h.rig.window));
    let feed = h.rig.desk().feed().expect("feed");
    assert_ne!(feed.row(click.hit.index).expect("new row").rev, old);
    assert!(!feed.view().surface().hit_is_current(&click.hit));
    h.rig.desk().feed_click(&click);
    assert_eq!(h.reads(), 0);
    assert!(!h.rig.desk().settings_open());
    assert_eq!(h.effects(), 0);
}

#[test]
fn invalid_defaults_and_dirty_cross_machine_fields_stay_on_the_retained_tab() {
    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    finish(&mut h, &[A, B]);
    h.rig.desk().set_settings_tab(Tab::Defaults);
    h.rig.nudge();
    let r = field(&mut h.rig, "Budget (runs per hour, positive when enabled)");
    h.rig.click(r.x + r.w * 0.5, r.y + r.h * 0.5);
    h.rig.cmd('a', ev_host::code::A);
    h.rig.type_text("invalid-budget");
    h.click(Some("alpha"), A);
    assert_eq!(h.rig.desk().settings_tab(), Tab::Defaults);
    assert!(painted(
        &h.rig,
        "Correct the invalid Defaults budget before opening connection settings."
    ));
    assert!(h.rig.desk().providers_dirty());
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "invalid budget retained with visible notice");

    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    finish(&mut h, &[A, B]);
    let r = field(&mut h.rig, "Name");
    h.rig.click(r.x + r.w * 0.5, r.y + r.h * 0.5);
    h.rig.cmd('a', ev_host::code::A);
    h.rig.type_text("edited Alpha");
    let beta = ev_live::SessionKey::new(
        "beta",
        &ev_protocol::child_id(ev_desk::staged_feed::ID, "child-call"),
    );
    h.rig.desk().open_session(&beta);
    h.notifications.until(&mut h.rig, "beta feed", |d| {
        d.feed().is_some_and(|f| {
            f.key() == &beta
                && matches!(f.snapshot().status, ev_live::Status::Live)
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
    });
    h.click(Some("beta"), A);
    assert_eq!(h.rig.desk().providers_machine(), Some("alpha"));
    assert!(h.rig.desk().providers_dirty());
    assert!(painted(
        &h.rig,
        "Save or discard provider changes before switching machines."
    ));
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "dirty cross-machine provider fields retained");
}

#[test]
fn general_drafts_survive_recovery_and_superseding_machine_attempts_do_not_queue_reads() {
    let mut h = Harness::with_general_files();
    h.rig.desk().set_settings_open(true);
    h.rig.nudge();
    h.notifications
        .until(&mut h.rig, "owned settings files consumed", |d| {
            d.settings_consumed() >= 2 && !d.settings_busy()
        });
    h.rig.click_label("SSH workers ▸");
    h.rig.click_label("Add SSH worker");
    assert!(h.rig.desk().settings_dirty());
    h.click(Some("alpha"), A);
    finish(&mut h, &[A, B]);
    assert!(h.rig.desk().settings_dirty());
    h.rig.desk().set_settings_tab(Tab::General);
    h.rig.nudge();
    assert!(h.rig.desk().settings_dirty());
    assert_eq!(h.effects(), 0);
    assert_rests(&mut h.rig, "General draft survives provider reveal");

    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    let read = h.next();
    let beta = ev_live::SessionKey::new(
        "beta",
        &ev_protocol::child_id(ev_desk::staged_feed::ID, "child-call"),
    );
    h.rig.desk().open_session(&beta);
    h.notifications.until(&mut h.rig, "beta feed", |d| {
        d.feed().is_some_and(|f| {
            f.key() == &beta
                && matches!(f.snapshot().status, ev_live::Status::Live)
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
    });
    h.click(Some("beta"), A);
    assert_eq!(h.reads(), 1);
    let notice = "Provider settings are busy. Wait for the current request before opening another connection.";
    assert!(painted(&h.rig, notice));
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(&[A, B]))).expect("old read");
    h.consumed(before);
    assert!(painted(&h.rig, notice));
    assert!(!painted(&h.rig, "Connection details"));
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
}
