//! Turns: the header folds the turn, new turns open, chosen folds stay
//! (`docs/ev-view/feed.md`, "Turns").

use crate::common;

use common::{Rig, journal, more_turns};
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;

/// `(index, id)` of the turn headers.
fn turns(rig: &mut Rig) -> Vec<(usize, u64)> {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(&*r.body, RowBody::Turn(_)))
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

fn click_header(rig: &mut Rig, index: usize) {
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .row(index)
        .expect("row")
        .id
        .0;
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Fold.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

#[test]
fn every_turn_opens_with_the_session_and_a_click_on_the_header_folds_one() {
    let mut rig = Rig::with_journal(&journal(&[("one", "a"), ("two", "b")]));
    let all = turns(&mut rig);
    assert_eq!(all.len(), 2);
    for &(_, id) in &all {
        assert!(!folded(&mut rig, id), "opening a session opens every turn");
    }
    click_header(&mut rig, all[0].0);
    assert!(folded(&mut rig, all[0].1), "the header folds its turn");
    assert!(!folded(&mut rig, all[1].1), "and no other");
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .folds()
            .collapsed
            .contains(&all[0].1)
    );
    click_header(&mut rig, all[0].0);
    assert!(!folded(&mut rig, all[0].1), "a second click opens it");
}

#[test]
fn a_new_turn_opens_and_the_folds_the_reader_chose_stay() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("one", "a"), ("two", "b")]));
    let first = turns(&mut rig);
    click_header(&mut rig, first[1].0);
    assert!(folded(&mut rig, first[1].1));
    bus.append(&more_turns(2, &[("three", "c")]));
    rig.settle("the third turn is in", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .rows
                .iter()
                .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
                .count()
                == 3
        })
    });
    let all = turns(&mut rig);
    assert_eq!(all.len(), 3);
    assert!(
        folded(&mut rig, all[1].1),
        "the fold the reader chose stays"
    );
    assert!(!folded(&mut rig, all[0].1));
    assert!(!folded(&mut rig, all[2].1), "a new turn opens as it starts");
}

/// A close event after the two turns of [`journal`] (ten events).
const CLOSE: &str = r#"{"seq":12,"time":"2026-10-18T10:07:00Z","type":"close"}"#;

#[test]
fn every_turn_of_a_session_that_is_closed_when_opened_is_one_line() {
    let text = format!("{}\n{CLOSE}", journal(&[("one", "a"), ("two", "b")]));
    let mut rig = Rig::with_journal(&text);
    assert!(rig.desk().feed().expect("feed").snapshot().closed);
    let all = turns(&mut rig);
    assert_eq!(all.len(), 2);
    for &(_, id) in &all {
        assert!(folded(&mut rig, id), "the old viewer never opens history");
    }
    // the reader can still open one
    click_header(&mut rig, all[0].0);
    assert!(!folded(&mut rig, all[0].1));
    assert!(folded(&mut rig, all[1].1));
}

#[test]
fn a_session_that_closes_while_the_reader_has_it_open_keeps_its_turns_open() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("one", "a"), ("two", "b")]));
    bus.append(CLOSE);
    rig.settle("the close is in", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().closed)
    });
    for (_, id) in turns(&mut rig) {
        assert!(!folded(&mut rig, id), "only opening a closed one folds");
    }
}
