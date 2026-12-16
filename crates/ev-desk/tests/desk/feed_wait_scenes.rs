//! synthetic capture journals are valid, and only their approval source accepts commands.

use std::sync::Arc;
use std::time::Duration;

use ev_desk::staged_feed::{self, FeedWorld};
use ev_live::row::{Decision, QuestionState};
use ev_live::{Command, Fold, Folder, RowBody, Signal, Source};

#[test]
fn wait_capture_journals_keep_historical_pending_rows_and_exact_current_targets() {
    for world in [FeedWorld::Approvals, FeedWorld::Questions] {
        let text = staged_feed::journal(world).text();
        let events: Vec<ev_protocol::Event> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("event"))
            .collect();
        let mut state = ev_protocol::State::default();
        for event in &events {
            state
                .apply(event)
                .unwrap_or_else(|error| panic!("{} {}: {error}", event.seq, event.kind));
        }
        let mut folder = Folder::new(Arc::from(staged_feed::ID));
        folder.apply(
            events
                .into_iter()
                .map(|event| Signal::Event(Box::new(event))),
        );
        let snap = folder.snapshot(Duration::ZERO);
        match world {
            FeedWorld::Approvals => {
                assert_eq!(
                    snap.approval.as_ref().expect("pending approval").id,
                    "pending"
                );
                assert!(snap.approval_row.is_some());
                assert_eq!(
                    snap.rows
                        .iter()
                        .filter(|r| matches!(&*r.body, RowBody::Approval(_)))
                        .count(),
                    5
                );
                assert_eq!(snap.rows.iter().filter(|r| matches!(&*r.body, RowBody::Approval(a) if a.decision == Decision::Pending)).count(), 2);
            }
            FeedWorld::Questions => {
                assert!(snap.question.is_none() && snap.question_row.is_none());
                assert_eq!(
                    snap.rows
                        .iter()
                        .filter(|r| matches!(&*r.body, RowBody::Question(_)))
                        .count(),
                    4
                );
                for row in &snap.rows {
                    if let RowBody::Question(q) = &*row.body {
                        assert_eq!(
                            row.fold,
                            if q.state == QuestionState::Pending {
                                Fold::None
                            } else {
                                Fold::Open
                            }
                        );
                    }
                }
            }
            _ => unreachable!("the two wait worlds"),
        }
    }
}

#[test]
fn only_the_dedicated_approval_world_accepts_claim_and_decide_without_settlement() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    for world in [FeedWorld::Approvals, FeedWorld::Questions, FeedWorld::Shell] {
        let (source, key) = staged_feed::staged(world);
        for command in [
            Command::Claim,
            Command::Decide {
                approval: "pending".into(),
                approved: true,
                reason: String::new(),
            },
        ] {
            let result = runtime.block_on(source.request(key.clone(), command));
            assert_eq!(result.is_ok(), matches!(world, FeedWorld::Approvals));
        }
        let result = runtime.block_on(source.request(
            key,
            Command::Submit {
                id: "not-sent".into(),
                text: "not-sent".into(),
                mode: ev_live::SubmitMode::Queue,
                attachments: Vec::new(),
                take_control: false,
            },
        ));
        assert!(
            result.is_err(),
            "the synthetic source never accepts a message"
        );
    }
}

#[test]
fn capture_worlds_fit_the_complete_wait_rows_in_the_narrow_window() {
    use crate::common::screen;
    use ev_desk::feed::hit::Hit;
    for world in [FeedWorld::Approvals, FeedWorld::Questions] {
        let questions = matches!(world, FeedWorld::Questions);
        let (mut rig, notifications) = capture_rig(world);
        rig.resize(640.0, 1000.0);
        let feed = rig.desk().feed().expect("feed");
        let open: Vec<_> = feed.snapshot().rows.iter().enumerate().filter_map(|(at, row)| {
            (matches!(&*row.body, RowBody::Turn(_)) || (questions && matches!(&*row.body, RowBody::Question(q)
                if q.state == QuestionState::Answered || (q.state == QuestionState::Withdrawn && !q.reason.is_empty())))).then_some(at)
        }).collect();
        for at in open {
            if feed.fold_open(at) == Some(false) {
                feed.toggle(at);
            }
        }
        let first_turn = feed
            .snapshot()
            .rows
            .iter()
            .find(|r| matches!(&*r.body, RowBody::Turn(_)))
            .expect("first turn")
            .id
            .0;
        feed.jump_to_row(first_turn, &mut Frames);
        feed.view()
            .surface_mut()
            .scroll_to(ev_ui::surface::Anchor::Row {
                id: first_turn,
                offset: 0.0,
            });
        rig.nudge();
        notifications.until(&mut rig, "capture rows prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
        if !questions {
            let row = rig
                .desk()
                .feed()
                .expect("feed")
                .snapshot()
                .approval_row
                .expect("pending")
                .0;
            screen::click_on(&mut rig, row, Hit::Decide(true));
            notifications.until(&mut rig, "accepted journal wait painted", |desk| {
                desk.feed().is_some_and(|f| {
                    f.composer.is_deciding()
                        && !f.composer.awaits()
                        && f.composer.error().is_none()
                        && f.view()
                            .layout()
                            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                })
            });
        }
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_to(ev_ui::surface::Anchor::Row {
                id: first_turn,
                offset: 0.0,
            });
        rig.nudge();
        notifications.until(&mut rig, "overview aligned after final heights", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
        assert_contained(&mut rig, questions);
    }
}

struct Frames;

impl ev_ui::FrameRequest for Frames {
    fn request_frame(&mut self) {}
}

fn capture_rig(world: FeedWorld) -> (crate::common::Rig, crate::common::wakes::Notifications) {
    use crate::common::{Rig, calm, wakes::Notifications};
    use ev_desk::app::Setup;
    use ev_live::{Firehose, Params, Status};
    let (source, key) = staged_feed::staged(world);
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(&mut rig, "capture world and catalogs", |desk| {
        desk.hub().projects().generation() == 1
            && !desk.hub().projects_asking()
            && desk.feed().is_some_and(|f| {
                matches!(f.snapshot().status, Status::Live)
                    && f.view().layout().is_some_and(|l| {
                        !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                    })
            })
    });
    (rig, notifications)
}

fn assert_contained(rig: &mut crate::common::Rig, questions: bool) {
    let feed = rig.desk().feed().expect("feed");
    let targets: Vec<_> = feed
        .snapshot()
        .rows
        .iter()
        .filter(|r| {
            if questions {
                matches!(&*r.body, RowBody::Question(_))
            } else {
                matches!(&*r.body, RowBody::Approval(_))
            }
        })
        .map(|r| r.id.0)
        .collect();
    let surface = feed.view().surface();
    let view = surface.shown_viewport();
    let shown: Vec<_> = surface
        .shown_rows()
        .filter(|r| targets.contains(&r.id))
        .collect();
    assert_eq!(shown.len(), targets.len());
    for row in shown {
        assert!(
            row.rect.y >= view.y - 0.5 && row.rect.y + row.rect.h <= view.y + view.h + 0.5,
            "questions={questions}: {:?} outside {:?}",
            row.rect,
            view
        );
    }
}
