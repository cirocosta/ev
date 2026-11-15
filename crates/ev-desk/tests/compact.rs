//! Compact: one viewer-wide setting that decides how activity groups
//! start (`docs/ev-view/feed.md`, "Activity groups").

mod common;

use common::{Rig, calm, key_of};
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_live::RowBody;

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
    let mut rig = Rig::new(calm(), 1);
    rig.firehose.pause_live();
    rig.ready();
    assert!(groups(&mut rig).len() >= 2, "the world has groups");
    rig
}

#[test]
fn groups_start_open_and_compact_collapses_every_one_and_off_opens_every_one() {
    let mut rig = world();
    let all = groups(&mut rig);
    assert!(all.iter().all(|&(_, id)| !folded(&mut rig, id)));
    // the reader closes one: Compact drops that choice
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
    // the reader opens one; turning Compact off opens every group
    rig.desk().set_compact(false);
    rig.pump();
    for &(_, id) in &all {
        assert!(!folded(&mut rig, id), "every group opens");
    }
}

#[test]
fn compact_never_folds_a_turn_and_later_groups_start_collapsed() {
    let mut rig = world();
    rig.desk().set_compact(true);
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
            folded(&mut rig, id),
            "every group, new ones too, is collapsed"
        );
    }
}

#[test]
fn opening_a_group_with_compact_on_turns_it_off_and_the_others_stay_collapsed() {
    let mut rig = world();
    rig.desk().set_compact(true);
    rig.pump();
    let all = groups(&mut rig);
    let (at, opened) = all[1];
    rig.desk().toggle_fold(at);
    rig.pump();
    assert!(!rig.desk().compact(), "Compact turned off");
    assert!(!folded(&mut rig, opened), "the group opened");
    for &(_, id) in all.iter().filter(|&&(_, id)| id != opened) {
        assert!(folded(&mut rig, id), "the others stay collapsed");
    }
}

#[test]
fn jumping_to_an_item_keeps_compact_on() {
    let mut rig = world();
    rig.desk().set_compact(true);
    rig.pump();
    let all = groups(&mut rig);
    let (at, group) = all[0];
    // the item under the group: a reveal opens the group and not Compact
    let feed = rig.desk().feed().expect("feed");
    let inner = feed.snapshot().rows.get(at + 1).expect("an item").id.0;
    feed.view().surface_mut().reveal(inner);
    assert!(!folded(&mut rig, group), "the group holds the item: open");
    assert!(rig.desk().compact(), "Compact stays on");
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
        let mut rig = Rig::with_setup(setup, firehose);
        rig.firehose.pause_live();
        rig.ready();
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
        rig.desk().shutdown();
    }
    // the file says Compact was off when those folds were chosen; now it is on
    std::fs::write(dir.path().join("view-layout.json"), r#"{"compact":true}"#).expect("layout");
    let (persist, restored) = Persist::open(records).expect("reopen");
    assert!(restored.compact.on(), "Compact is remembered");
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    setup.open = vec![key];
    let mut rig = Rig::with_setup(setup, firehose);
    rig.firehose.pause_live();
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
