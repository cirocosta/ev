//! the two MCP capture poses retain their exact four states in a narrow prepared window.

use crate::common::{Rig, calm, screen, wakes::Notifications};
use ev_desk::{
    app::Setup,
    staged_feed::{self, FeedWorld},
};
use ev_live::{Command, Firehose, Folder, Params, RowBody, Signal, Source, Status};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn mcp_capture_journal_is_admitted_and_keeps_all_four_display_targets_without_commands() {
    let text = staged_feed::journal(FeedWorld::McpApprovals).text();
    let events: Vec<ev_protocol::Event> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("event"))
        .collect();
    let mut authority = ev_protocol::State::default();
    for event in &events {
        authority.apply(event).expect("valid synthetic journal");
    }
    let mut folder = Folder::new(Arc::from(staged_feed::ID));
    folder.apply(events.into_iter().map(|e| Signal::Event(Box::new(e))));
    let snap = folder.snapshot(Duration::ZERO);
    let labels: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|r| {
            if let RowBody::Approval(a) = &*r.body {
                Some(a.tool.as_ref())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(labels.len(), 4);
    assert_eq!(
        &labels[..3],
        &[
            "lookup on warehouse",
            "lookup on warehouse",
            "mcp_select_tool"
        ]
    );
    assert!(labels[3].starts_with("Find a remote tool"));
    assert_eq!(snap.approval.as_ref().expect("search").tool, "mcp_search");
    let (source, key) = staged_feed::staged(FeedWorld::McpApprovals);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    for command in [
        Command::Claim,
        Command::Decide {
            approval: "mcp-search".into(),
            approved: true,
            reason: String::new(),
        },
    ] {
        assert!(
            runtime
                .block_on(source.request(key.clone(), command))
                .is_err()
        );
    }
}

#[test]
fn all_four_mcp_capture_rows_fit_at_640_by_800_with_sidebar_and_real_hits() {
    let (mut rig, notifications) = capture_rig();
    rig.resize(640.0, 800.0);
    let feed = rig.desk().feed().expect("feed");
    let turns: Vec<_> = feed
        .snapshot()
        .rows
        .iter()
        .enumerate()
        .filter_map(|(at, r)| matches!(&*r.body, RowBody::Turn(_)).then_some(at))
        .collect();
    let first = feed.snapshot().rows.get(turns[0]).expect("turn").id.0;
    for at in turns {
        if feed.fold_open(at) == Some(false) {
            feed.toggle(at);
        }
    }
    align(&mut rig, &notifications, first);
    // real prepared heights can change the initial anchor; align after that publication.
    align(&mut rig, &notifications, first);
    let targets: Vec<_> = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .filter_map(|r| matches!(&*r.body, RowBody::Approval(_)).then_some(r.id.0))
        .collect();
    assert_eq!(targets.len(), 4);
    let root = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("root")
        .0;
    for id in targets {
        let shown = screen::row(&mut rig, id).expect("complete visible row");
        let feed = rig.desk().feed().expect("feed");
        let surface = feed.view().surface();
        let view = surface.shown_viewport();
        assert!(
            shown.rect.y >= view.y - 0.5 && shown.rect.y + shown.rect.h <= view.y + view.h + 0.5,
            "{:?} in {view:?}",
            shown.rect
        );
        let chunk = surface
            .shown_rows()
            .find(|r| r.id == id)
            .and_then(|r| r.chunk)
            .expect("chunk");
        for text in chunk.texts() {
            assert!(
                text.origin.x >= 0.0 && text.origin.x + text.lines.size.w <= chunk.size().w + 0.5
            );
            assert!(
                text.origin.y >= 0.0 && text.origin.y + text.lines.size.h <= chunk.size().h + 0.5
            );
        }
        if id == root {
            assert!(
                shown.has("Find") && shown.has("…") && shown.has("Approve") && shown.has("Deny")
            );
        }
        assert_eq!(
            screen::hit_point(&mut rig, id, ev_desk::feed::hit::Hit::Decide(true)).is_some(),
            id == root
        );
    }
    assert!(!rig.desk().feed().expect("feed").composer.is_deciding());
}

fn capture_rig() -> (Rig, Notifications) {
    let (source, key) = staged_feed::staged(FeedWorld::McpApprovals);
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
    notifications.until(&mut rig, "MCP capture world and catalogs", |desk| {
        desk.hub().projects().generation() == 1
            && !desk.hub().projects_asking()
            && desk.feed().is_some_and(|f| {
                matches!(f.snapshot().status, Status::Live)
                    && f.snapshot()
                        .approval
                        .as_ref()
                        .is_some_and(|a| a.id == "mcp-search")
                    && f.view().layout().is_some_and(|l| {
                        !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                    })
            })
    });
    (rig, notifications)
}

fn align(rig: &mut Rig, notifications: &Notifications, first: u64) {
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Row {
            id: first,
            offset: 0.0,
        });
    rig.nudge();
    notifications.until(rig, "MCP capture rows prepared", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .layout()
                .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
    });
}
