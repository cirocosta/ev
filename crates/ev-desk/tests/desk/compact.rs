//! Compact: one viewer-wide setting that decides how activity groups
//! start (`docs/desk.md`, "Activity groups").

use crate::common;

use common::events::Journal;
use common::{Rig, calm, key_of};
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_live::RowBody;
use ev_ui::surface::Anchor;
use serde_json::json;

/// `(index, id)` of every activity group of the active feed.
fn groups(rig: &mut Rig) -> Vec<(usize, u64)> {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(&*r.body, RowBody::Group(_)))
        .map(|(at, r)| (at, r.id.0))
        .collect()
}

fn folded(rig: &mut Rig, id: u64) -> bool {
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .is_folded(id)
}

fn world() -> Rig {
    let mut rig = Rig::new_paused(calm(), 1);
    rig.ready();
    assert!(groups(&mut rig).len() >= 2, "the world has groups");
    rig
}

#[test]
fn groups_start_closed_and_only_bulk_toggles_reset_overrides() {
    let mut rig = world();
    let all = groups(&mut rig);
    assert!(all.iter().all(|&(_, id)| folded(&mut rig, id)));
    rig.desk().set_compact(false);
    assert!(all.iter().all(|&(_, id)| !folded(&mut rig, id)));
    let (first_at, first) = all[0];
    rig.desk().toggle_fold(first_at);
    assert!(folded(&mut rig, first));
    rig.desk().set_compact(true);
    rig.pump();
    assert!(rig.desk().compact());
    for &(_, id) in &all {
        assert!(folded(&mut rig, id), "every group collapses");
    }
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.folds().collapsed.is_empty() && feed.folds().expanded.is_empty());
    rig.desk().toggle_fold(first_at);
    rig.desk().set_compact(true); // same preference, not a bulk toggle
    assert!(!folded(&mut rig, first));
    rig.desk().set_compact(false);
    rig.pump();
    for &(_, id) in &all {
        assert!(!folded(&mut rig, id), "every group opens");
    }
}

#[test]
fn compact_never_folds_a_turn_and_later_groups_start_collapsed() {
    let mut rig = world();
    let (at, opened) = groups(&mut rig)[0];
    rig.desk().toggle_fold(at);
    rig.pump();
    let turns: Vec<u64> = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
            .map(|r| r.id.0)
            .collect()
    };
    assert_ne!(turns.len(), 0, "the world has turns");
    for id in turns {
        assert!(!folded(&mut rig, id), "a turn is not folded by Compact");
    }
    // groups that appear later, in the running turn, start collapsed
    let before = groups(&mut rig).len();
    rig.firehose.resume_live();
    rig.settle("a new group arrived", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .rows
                .iter()
                .filter(|r| matches!(&*r.body, RowBody::Group(_)))
                .count()
                > before
        })
    });
    for (_, id) in groups(&mut rig) {
        assert!(
            folded(&mut rig, id) == (id != opened),
            "only the group explicitly opened stays open, including after streaming"
        );
    }
}

#[test]
fn opening_one_group_survives_a_tab_reopen_without_opening_its_neighbors() {
    let mut rig = world();
    let key = key_of(&rig, 0);
    let all = groups(&mut rig);
    let (at, opened) = all[1];
    rig.desk().toggle_fold(at);
    rig.pump();
    rig.desk().close_tab(0);
    rig.desk().open_session(&key);
    rig.ready();
    assert!(rig.desk().compact(), "Compact stays on");
    assert!(!folded(&mut rig, opened), "the group opened");
    for &(_, id) in all.iter().filter(|&&(_, id)| id != opened) {
        assert!(folded(&mut rig, id), "the others stay collapsed");
    }
}

fn persisted_world(records: &Records, key: Option<ev_live::SessionKey>) -> Rig {
    let (persist, restored) = Persist::open(records.clone()).expect("open");
    let (mut setup, firehose) = showcase::setup(calm(), usize::from(key.is_none()));
    setup.persist = Some(persist);
    setup.restored = restored;
    if let Some(key) = key {
        setup.open = vec![key];
    }
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig
}

#[test]
fn default_compact_keeps_a_saved_expansion_even_if_the_tab_was_closed() {
    let dir = tempfile::tempdir().unwrap();
    let records = Records::new(dir.path());
    let mut rig = persisted_world(&records, None);
    assert!(rig.desk().compact());
    let key = key_of(&rig, 0);
    let (at, id) = groups(&mut rig)[0];
    rig.desk().toggle_fold(at);
    rig.desk().close_tab(0);
    rig.desk().shutdown();
    drop(rig);

    let mut rig = persisted_world(&records, Some(key));
    assert!(rig.desk().compact());
    assert!(!folded(&mut rig, id));
}

#[test]
fn bulk_toggles_reset_closed_tabs_and_explicit_open_all_survives_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let records = Records::new(dir.path());
    let mut rig = persisted_world(&records, None);
    let key = key_of(&rig, 0);
    let (at, id) = groups(&mut rig)[0];
    rig.desk().toggle_fold(at);
    rig.desk().close_tab(0);
    rig.desk().set_compact(false);
    rig.desk().set_compact(true);
    rig.desk().shutdown();
    drop(rig);

    let mut rig = persisted_world(&records, Some(key.clone()));
    assert!(folded(&mut rig, id));
    rig.desk().set_compact(false);
    rig.desk().shutdown();
    drop(rig);

    let mut rig = persisted_world(&records, Some(key));
    assert!(!rig.desk().compact());
    assert!(
        groups(&mut rig)
            .iter()
            .all(|&(_, id)| !folded(&mut rig, id))
    );
}

#[test]
fn compact_is_remembered_and_group_folds_of_the_other_setting_are_dropped() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let (key, group, tool);
    {
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        let (mut setup, firehose) = showcase::setup(calm(), 1);
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        rig.desk().set_compact(false);
        key = key_of(&rig, 0);
        let all = groups(&mut rig);
        group = all[0];
        // a closed tool call that is not inside a group's fold
        tool = {
            let feed = rig.desk().feed().expect("feed");
            feed.snapshot()
                .rows
                .iter()
                .enumerate()
                .find(|(_, r)| {
                    matches!(&*r.body, RowBody::Tool(_)) && r.fold == ev_live::Fold::Closed
                })
                .map(|(at, r)| (at, r.id.0))
                .expect("a closed tool call")
        };
        rig.desk().toggle_fold(group.0);
        rig.desk().toggle_fold(tool.0);
        assert!(folded(&mut rig, group.1));
        rig.desk().close_tab(0);
        // change the current preference without reopening the saved tab
        rig.desk().set_compact(true);
        rig.desk().shutdown();
    }
    let (persist, restored) = Persist::open(records).expect("reopen");
    assert!(restored.compact.on(), "Compact is remembered");
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    setup.open = vec![key];
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    assert!(rig.desk().compact());
    let feed = rig.desk().feed().expect("feed");
    let folds = feed.folds();
    assert!(
        !folds.collapsed.contains(&group.1) && !folds.expanded.contains(&group.1),
        "the group's fold from the other setting is gone"
    );
    assert!(
        folds.expanded.contains(&tool.1),
        "a fold that is not a group's stays"
    );
    assert!(folded(&mut rig, group.1), "and the group follows Compact");
}

#[test]
fn compact_keeps_what_is_read_where_it_is() {
    let text = |name: &str| {
        let parts: Vec<_> = (0..40).map(|n| format!("{name} {n}")).collect();
        json!({"role": "assistant", "text": parts.join("\n\n")})
    };
    let mut j = Journal::new(json!({}));
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(0, "message", json!({"role": "user", "text": "go"}));
    j.push(0, "message", text("before"));
    for n in 0..60 {
        j.call(
            1,
            &format!("c{n}"),
            "shell",
            json!({"command": format!("echo {n}")}),
            json!({"text": "ok", "facts": {"shell": {"id": "", "exit_code": 0}}}),
        );
    }
    j.push(2, "message", text("after"));
    j.push(3, "turn.end", json!({"id": "t1", "status": "done"}));
    let mut rig = Rig::with_journal(&j.text());
    rig.desk().set_compact(false);
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    let read = feed
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(t) if &*t.text == "after 0"));
    let id = read.expect("the answer").id.0;
    let top = |rig: &mut Rig| {
        let surface = rig.desk().feed().expect("feed").view().surface();
        surface.row_top(id).expect("laid out")
    };
    // commands fill the view above the answer
    for _ in 0..2 {
        let feed = rig.desk().feed().expect("feed");
        feed.reader_scrolled();
        let surface = feed.view().surface_mut();
        surface.scroll_to(Anchor::Row { id, offset: 300.0 });
        // a wheel step holds the view by its first row, a command
        surface.scroll_by(1.0);
        rig.nudge();
    }
    let before = top(&mut rig);
    rig.desk().set_compact(true);
    rig.nudge();
    assert!(
        (top(&mut rig) - before).abs() < 1.0,
        "{before} moved to {}",
        top(&mut rig)
    );
}
