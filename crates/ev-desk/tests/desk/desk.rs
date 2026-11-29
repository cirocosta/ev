//! The real window, headless: the scripted host, the null presenter, the
//! fixed-metrics shaper and the firehose with a fixed seed.

use crate::common;

use std::time::Duration;

use common::{Rig, calm, digit, key_of};
use ev_desk::instance::Request;
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_desk::wiring::Mail;
use ev_host::{Appearance, Command, Host, Key, Modifiers, code};
use ev_live::{Fold, Row, RowBody, SessionKey};
use ev_ui::surface::Anchor;

/// A tool call that starts closed: one the reader can open.
fn is_closed_tool(row: &Row) -> bool {
    matches!(&*row.body, RowBody::Tool(_)) && row.fold == Fold::Closed
}

#[test]
fn a_click_on_a_sidebar_row_opens_the_session_and_a_second_click_shows_its_tab() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(rig.desk().tabs().is_empty());
    let wanted = rig.desk().sidebar().key_at(0).expect("a listed session");
    // the first row is under the toolbar (46) and the filters (108)
    rig.click(100.0, 180.0);
    assert_eq!(rig.desk().tabs().len(), 1);
    assert_eq!(rig.desk().active_key(), Some(&wanted));
    // the same row again finds the tab instead of making another
    rig.click(100.0, 180.0);
    assert_eq!(rig.desk().tabs().len(), 1);
    // and the session is followed: its snapshot arrives
    rig.ready();
    assert!(rig.desk().feed().expect("feed").snapshot().rows.len() > 10);
}

#[test]
fn tabs_activate_close_evict_and_reopen() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<SessionKey> = (0..14).map(|n| key_of(&rig, n)).collect();
    for key in &keys[..12] {
        rig.desk().open_session(key);
    }
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), 12);
    rig.desk().activate_tab(0);
    // opening a thirteenth closes the one used longest ago: tab 1
    rig.desk().open_session(&keys[12]);
    assert_eq!(rig.desk().tabs().len(), 12);
    assert!(rig.desk().tabs().find(&keys[1]).is_none());
    assert!(rig.desk().tabs().find(&keys[0]).is_some());
    // closing a tab releases its follow; the hub keeps it warm
    let before = rig.desk().hub().tasks();
    let last = rig.desk().tabs().len() - 1;
    rig.desk().close_tab(last);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), 11);
    assert!(rig.desk().hub().tasks() <= before);
    // reopen brings back the one closed last
    rig.cmd('t', code::T);
    assert_eq!(rig.desk().tabs().len(), 11, "no shift: not the shortcut");
    rig.key(Key::char('t'), Modifiers::META | Modifiers::SHIFT, code::T);
    assert_eq!(rig.desk().tabs().len(), 12);
    assert_eq!(rig.desk().active_key(), Some(&keys[12]));
}

#[test]
fn shortcuts_run_the_products_commands() {
    let mut rig = Rig::new(calm(), 3);
    rig.ready();
    assert_eq!(rig.desk().tabs().active(), Some(0));
    let (c, hw) = digit(2);
    rig.cmd(c, hw);
    assert_eq!(rig.desk().tabs().active(), Some(1));
    let (c, hw) = digit(9);
    rig.cmd(c, hw);
    assert_eq!(rig.desk().tabs().active(), Some(2), "9 is the last tab");
    let shifted = Modifiers::META | Modifiers::SHIFT;
    rig.key(Key::char(']'), shifted, code::RIGHT_BRACKET);
    assert_eq!(rig.desk().tabs().active(), Some(0), "next wraps");
    rig.key(Key::char('['), shifted, code::LEFT_BRACKET);
    assert_eq!(rig.desk().tabs().active(), Some(2));
    assert!(rig.desk().sidebar_open());
    rig.cmd('b', code::B);
    assert!(!rig.desk().sidebar_open());
    rig.cmd('b', code::B);
    assert!(rig.desk().sidebar_open());
    rig.cmd('w', code::W);
    assert_eq!(rig.desk().tabs().len(), 2);
    // the menu items send the same actions
    rig.script
        .command(Command::Menu(ev_desk::keys::Action::PreviousTab.menu_id()));
    rig.pump();
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open());
    // the first event also installed the menus
    assert_ne!(rig.script.host().menus, []);
}

#[test]
fn a_tool_output_folds_and_unfolds_and_its_row_grows() {
    let mut rig = Rig::new_paused(calm(), 1);
    rig.ready();
    let (index, id) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find(|(_, r)| is_closed_tool(r))
            .map(|(at, r)| (at, r.id.0))
            .expect("a tool that folds")
    };
    let closed = rig.desk().feed().expect("feed").toggle(index);
    assert_eq!(closed, Some((id, true)), "the first toggle opens it");
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .expanded
            .contains(&id)
    );
    rig.pump();
    let reopened = rig.desk().feed().expect("feed").toggle(index);
    assert_eq!(reopened, Some((id, false)));
    assert!(
        !rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .expanded
            .contains(&id)
    );
    // a row that cannot fold ignores the toggle
    let plain = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .position(|r| r.fold == Fold::None)
            .expect("a plain row")
    };
    assert_eq!(rig.desk().feed().expect("feed").toggle(plain), None);
}

#[test]
fn the_approve_button_sends_a_decide_request_and_the_approval_goes() {
    let params = ev_live::Params {
        approval_every: 1,
        replay_events: 40,
        events_per_sec: 100.0,
        ..calm()
    };
    let mut rig = Rig::new(params, 1);
    rig.settle("an approval waits", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().approval.is_some())
    });
    rig.pump();
    let asked = rig
        .desk()
        .feed()
        .and_then(|f| f.snapshot().approval.as_ref().map(|a| a.call_id.clone()))
        .expect("the approval that waits");
    let _deny = rig.decide_point(false);
    rig.decide(true);
    // the journal writes the decision, and that approval leaves the
    // snapshot. Every tool round asks again, so the next one can already
    // wait when a frame looks: the barrier is that this call is gone, not
    // that nothing waits.
    rig.settle("the approval was decided", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .approval
                .as_ref()
                .is_none_or(|a| a.call_id != asked)
        })
    });
    assert!(rig.desk().requests().sessions().len() <= 1);
}

#[test]
fn an_explicitly_collapsed_sidebar_without_persistence_stays_collapsed() {
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = None;
    setup.restored.sidebar_open = false;
    let mut rig = Rig::with_setup(setup, firehose);
    assert!(!rig.desk().sidebar_open(), "the caller asked for collapsed");
}

#[test]
fn state_saved_is_restored_into_a_new_window() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let keys;
    let (open_id, anchor);
    {
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        let (mut setup, firehose) = showcase::setup(calm(), 3);
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        assert!(!rig.desk().sidebar_open(), "fresh layout starts collapsed");
        keys = (0..3).map(|n| key_of(&rig, n)).collect::<Vec<_>>();
        rig.desk().activate_tab(1);
        rig.ready();
        let index = {
            let feed = rig.desk().feed().expect("feed");
            feed.snapshot()
                .rows
                .iter()
                .position(is_closed_tool)
                .expect("a tool that folds")
        };
        open_id = rig.desk().toggle_fold(index).expect("opened").0;
        rig.desk().set_sidebar_width(333.0);
        rig.desk().toggle_sidebar();
        rig.nudge();
        rig.ready();
        let feed = rig.desk().feed().expect("feed");
        feed.view().surface_mut().scroll_by(-2500.0);
        rig.nudge();
        anchor = rig.desk().feed().expect("feed").anchor();
        rig.desk().shutdown();
    }
    let (persist, restored) = Persist::open(records).expect("reopen");
    assert_eq!(restored.tabs, keys);
    assert_eq!(restored.active, Some(1));
    let Anchor::Row { id, offset } = anchor else {
        panic!("the test must scroll away from the tail");
    };
    assert_eq!(restored.session(&keys[1]).anchor, Some((id, offset)));
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    assert_eq!(rig.desk().tabs().len(), 3);
    assert_eq!(rig.desk().tabs().active(), Some(1));
    assert!(
        rig.desk().sidebar_open(),
        "the saved open sidebar came back"
    );
    assert!((rig.desk().sidebar_width() - 333.0).abs() < 1.0);
    let feed = rig.desk().feed().expect("feed");
    assert!(
        feed.folds().expanded.contains(&open_id),
        "the fold came back"
    );
    assert_eq!(feed.anchor(), anchor, "and so did the place");
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.view().surface().anchor(),
        anchor,
        "the surface is at the place, not only the record"
    );
    assert!(!feed.following());
}

#[test]
fn a_reader_who_followed_the_end_follows_it_after_a_relaunch() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    {
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        let (mut setup, firehose) = showcase::setup(calm(), 2);
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        rig.desk().activate_tab(1);
        rig.ready();
        rig.desk().feed().expect("feed").follow_latest();
        rig.nudge();
        assert!(rig.desk().feed().expect("feed").following());
        rig.desk().shutdown();
    }
    let (persist, restored) = Persist::open(records).expect("reopen");
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    assert_eq!(rig.desk().tabs().active(), Some(1));
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.following(), "the follow came back, not a placed view");
    assert_eq!(feed.view().surface().anchor(), Anchor::Tail);
}

#[test]
fn saving_a_collapsed_sidebar_restores_it_on_relaunch() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    {
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.layout(333.0, true);
        persist.flush().expect("save open sidebar");
    }
    {
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        let (mut setup, firehose) = showcase::setup(calm(), 0);
        setup.persist = Some(persist);
        setup.restored = restored;
        let mut rig = Rig::with_setup(setup, firehose);
        assert!(rig.desk().sidebar_open(), "start from a saved open sidebar");
        rig.desk().toggle_sidebar();
        rig.desk().shutdown();
    }
    let text = std::fs::read_to_string(records.layout()).expect("saved layout");
    let layout: serde_json::Value = serde_json::from_str(&text).expect("layout JSON");
    assert_eq!(
        layout["sidebar_open"], false,
        "false must be saved explicitly"
    );

    let (persist, restored) = Persist::open(records).expect("reopen");
    assert!(!restored.sidebar_open);
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    let mut rig = Rig::with_setup(setup, firehose);
    assert!(
        !rig.desk().sidebar_open(),
        "the saved collapsed sidebar came back"
    );
}

#[test]
fn a_second_launch_activates_opens_and_waits_for_unlisted_sessions() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    inbox.push(Mail::Request(Request::Activate), &waker);
    rig.pump();
    // the frame that consumes the request also flushes the host effect.
    assert_eq!(rig.script.host().activations(), 1);
    assert!(!rig.desk().activation_pending());
    inbox.push(Mail::Request(Request::Settings), &waker);
    rig.pump();
    assert!(rig.desk().settings_open());
    // open by a prefix of the id, on whichever machine lists it
    let wanted = key_of(&rig, 5);
    let prefix = wanted.id[..10].to_owned();
    inbox.push(Mail::Request(Request::Open { session: prefix }), &waker);
    rig.settle("the session opened", |desk| desk.tabs().len() == 1);
    assert_eq!(rig.desk().active_key(), Some(&wanted));
    assert!(!rig.desk().settings_open());
    // a session nobody lists is not an error: nothing opens, nothing breaks
    let ghost = "f".repeat(32);
    inbox.push(Mail::Request(Request::OpenLocal { session: ghost }), &waker);
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rig.desk().tabs().len(), 1);
}

#[test]
fn a_theme_switch_rebuilds_no_chunk_and_shapes_no_text() {
    let mut rig = Rig::new_paused(calm(), 1);
    rig.ready();
    // rows around the view finish preparing: let the pool go quiet first
    for _ in 0..10 {
        rig.nudge();
    }
    let before = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .stats()
        .clone();
    let sidebar = rig.desk().sidebar().view().surface().stats().clone();
    rig.script.set_appearance(Appearance::Light);
    let drawn = rig.pump();
    assert!(!rig.desk().dark());
    assert!(drawn >= 1, "the switch draws");
    let stats = *rig.script.handler().stats();
    assert_eq!(stats.layers_rebuilt, 0, "no chunk of the chrome rebuilt");
    assert_eq!(stats.texts_shaped, 0, "no text shaped again");
    let after = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .stats()
        .clone();
    assert_eq!(before.prepares_inline, after.prepares_inline);
    assert_eq!(before.prepares_pool, after.prepares_pool);
    assert_eq!(before.chunks_retained, after.chunks_retained);
    assert_eq!(
        sidebar.chunks_retained,
        rig.desk()
            .sidebar()
            .view()
            .surface()
            .stats()
            .chunks_retained
    );
}

#[test]
fn traffic_for_slots_that_are_not_on_screen_draws_no_frame() {
    // two tabs stream; the first is shown, so the second is background
    let params = ev_live::Params {
        events_per_sec: 400.0,
        summary_changes_per_sec: 0.0,
        ..calm()
    };
    let mut rig = Rig::new(params, 2);
    rig.ready();
    // the shown tab streams: its publishes draw frames
    let before = rig.frames();
    std::thread::sleep(Duration::from_millis(300));
    rig.pump();
    assert!(rig.frames() > before, "the active tab's events draw");
    // now show Settings, which covers the feed: every slot of a tab is
    // off screen, and the sidebar is hidden too
    rig.desk().set_settings_open(true);
    rig.desk().set_sidebar_open(false);
    // a background tab that had not said it was live yet is still
    // watched for its title: let that end
    for _ in 0..6 {
        rig.nudge();
        std::thread::sleep(Duration::from_millis(40));
    }
    rig.pump();
    let settled = rig.frames();
    let waker_fired = {
        std::thread::sleep(Duration::from_millis(500));
        rig.script.wake_pending()
    };
    rig.pump();
    assert_eq!(rig.frames(), settled, "no frame for background traffic");
    // the hub did publish: the follows moved on while the window slept
    let events: u64 = rig
        .desk()
        .tabs()
        .iter()
        .map(|t| t.data.slot().load().events)
        .sum();
    assert!(events > 600, "the follows kept streaming ({events})");
    let _ = waker_fired;
}

#[test]
fn reopen_activates_and_the_menus_exist_before_any_input() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(
        !rig.script.host().menus.is_empty(),
        "App::start installed the menus"
    );
    assert_eq!(rig.script.host().activations(), 0);
    rig.script.command(Command::Reopen);
    rig.pump();
    assert_eq!(rig.script.host().activations(), 1);
}

#[test]
fn a_system_quit_flushes_the_records_and_asks_the_host_to_quit() {
    let dir = tempfile::tempdir().expect("dir");
    let (persist, restored) = Persist::open(Records::new(dir.path())).expect("records");
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig.desk().set_sidebar_width(333.0);
    assert!(!rig.script.host().quit_called);
    rig.script.command(Command::QuitRequested);
    rig.settle("quit accepted", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    assert!(rig.desk().quit_requested());
    // the layout was written before the host was told yes
    let layout = std::fs::read_to_string(dir.path().join("view-layout.json")).expect("layout");
    assert!(layout.contains("333"), "{layout}");
}

#[test]
fn a_system_quit_can_retry_a_failed_save_without_editing_the_draft() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let (persist, restored) = Persist::open(records.clone()).expect("open");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.persist = Some(persist);
    setup.restored = restored;
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let key = key_of(&rig, 0);
    let path = records.workbench();
    std::fs::create_dir_all(&path).expect("block atomic replacement");
    rig.type_text("keep this exact draft");
    for _ in 0..2 {
        rig.desk().notify("waiting for save".to_owned());
        rig.script.command(Command::QuitRequested);
        rig.settle("save refused", |desk| {
            desk.notice()
                .is_some_and(|n| n.contains("Could not save workspace state"))
        });
        assert!(!rig.script.host().quit_called);
        assert!(!rig.desk().quit_requested());
    }
    std::fs::remove_dir(path).expect("allow atomic replacement");
    rig.script.command(Command::QuitRequested);
    rig.settle("retry accepted", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    let (_, restored) = Persist::open(records).expect("reopen");
    assert_eq!(restored.session(&key).draft, "keep this exact draft");
}

#[test]
fn a_middle_click_closes_a_tab_and_the_title_is_cut_by_the_toolkit() {
    let mut rig = Rig::new_paused(calm(), 3);
    rig.ready();
    let titles: Vec<String> = rig
        .desk()
        .tabs()
        .iter()
        .map(|tab| tab.data.label().to_owned())
        .collect();
    assert_eq!(titles.len(), 3);
    // the label is the whole title, whatever room the bar leaves it
    assert!(
        titles.iter().all(|t| !t.ends_with('\u{2026}')),
        "{titles:?}"
    );
    let doomed = key_of(&rig, 1);
    let at = rig.center_of(&titles[1]).expect("the tab");
    rig.middle_click(at.x, at.y);
    assert_eq!(rig.desk().tabs().len(), 2);
    assert!(rig.desk().tabs().iter().all(|tab| tab.key != doomed));
}
