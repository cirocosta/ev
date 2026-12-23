//! a fixed missing-key conversation, with no live events or sleeping waits.

use std::collections::HashMap;
use std::sync::Arc;

use ev_desk::{
    app::{Desk, Setup},
    staged::Staged,
    staged_feed::ID,
};
use ev_live::{DirectoryUpdate, Firehose, Params, Status};
use serde_json::json;

use super::{Rig, calm, events::Journal, listed, wakes::Notifications};

fn setup(compact: bool, tokens: bool) -> (Setup, Arc<Firehose>) {
    let mut journal = Journal::new(json!({}));
    let mut end = json!({"status": "error", "error": "no key", "reason": "credentials",
        "connection": "work-enterprise-connection-with-a-long-name"});
    if tokens {
        end["usage"] = json!({"input_tokens": 100, "output_tokens": 7});
    }
    if compact {
        journal.push(
            0,
            "input",
            json!({"id": "i", "mode": "queue", "compact": true}),
        );
        journal.push(0, "turn.start", json!({"id": "t"}));
        journal.push(
            0,
            "discard",
            json!({"input": "i", "reason": "compaction requested"}),
        );
        end["id"] = json!("t");
        journal.push(125, "turn.end", end);
    } else {
        journal.turn(1, (0, 125), "deploy", "", end);
    }
    let events = journal
        .text()
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let row = listed::summary(ID, None, 1_792_324_800_000);
    let key = row.key.clone();
    let source = Staged::new(
        vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: vec![row],
        }],
        HashMap::from([(ID.to_owned(), events)]),
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    (setup, firehose)
}

pub fn rig(compact: bool, tokens: bool) -> Rig {
    let (setup, firehose) = setup(compact, tokens);
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    finish(&mut rig, &notifications);
    rig
}

pub fn finish(rig: &mut Rig, notifications: &Notifications) {
    notifications.until(rig, "the missing-key fixture is ready", ready);
    rig.desk().focus_feed();
    // consume the last publish before any frame is measured.
    rig.nudge();
}

pub fn ready(desk: &mut Desk) -> bool {
    !desk.sidebar().is_empty()
        && desk.feed().is_some_and(|f| {
            matches!(f.snapshot().status, Status::Live)
                && f.view().layout().is_some_and(|l| {
                    !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                })
        })
}
