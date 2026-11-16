//! originating MCP display identity remains bounded and freshness guarded.

use crate::common::{feed_mcp as mcp, rest::assert_rests, screen};
use ev_desk::feed::hit::Hit;
use ev_live::Command;
use serde_json::json;

#[test]
fn all_mcp_labels_paint_pending_decided_and_readonly_without_changing_raw_targets() {
    for (name, args, expected) in [
        ("mcp__warehouse__lookup", json!({}), "lookup on warehouse"),
        (
            "mcp_select_tool",
            json!({"tool":"lookup","server":"warehouse"}),
            "lookup on warehouse",
        ),
        (
            "mcp_search",
            json!({"query":"find records"}),
            "find records",
        ),
    ] {
        for closed in [true, false] {
            let mut h = mcp::pending(name, &args);
            let row = mcp::target(&mut h);
            let shown = screen::row(&mut h.rig, row).expect("pending");
            assert!(
                shown.has(expected.split_whitespace().next().expect("label prefix")),
                "{}",
                shown.line()
            );
            assert!(shown.has(mcp::EFFECT) && shown.has("Approve") && shown.has("Deny"));
            assert_eq!(
                h.rig
                    .desk()
                    .feed()
                    .expect("feed")
                    .snapshot()
                    .approval
                    .as_ref()
                    .expect("raw target")
                    .tool,
                name
            );
            h.rig.resize(1200.0, 800.0);
            mcp::prepared(&mut h);
            assert!(
                screen::row(&mut h.rig, row)
                    .expect("wide pending")
                    .has(expected)
            );
            if closed {
                let seq = h.publish("close", json!({}));
                h.journal_consumed(seq);
            } else {
                screen::click_on(&mut h.rig, row, Hit::Decide(true));
                let gate = h.next();
                assert!(
                    matches!(gate.command, Command::Decide { ref approval, approved:true, .. } if approval == "mcp")
                );
                let id = gate.finish(&mut h.rig, Ok(()));
                h.consumed(id);
                let seq = h.publish("decision", json!({"approval":"mcp","approved":true}));
                h.journal_consumed(seq);
            }
            mcp::prepared(&mut h);
            let shown = screen::row(&mut h.rig, row).expect("one line");
            assert!(
                shown.has(expected) && shown.has(mcp::EFFECT),
                "{}",
                shown.line()
            );
            assert!(shown.has(if closed {
                "Requested approval"
            } else {
                "Approved"
            }));
            assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
            assert_rests(&mut h.rig, "MCP approval summary");
        }
    }
}

#[test]
fn long_unicode_mcp_headers_and_controls_stay_inside_the_prepared_row() {
    let dirty = format!("{}\n\u{202e}suffix", "界élookup ".repeat(20));
    for (name, args) in [
        (format!("mcp__storage\n\u{202e}east__{dirty}"), json!({})),
        (
            "mcp_select_tool".into(),
            json!({"tool":dirty,"server":"storage\n\u{202e}east"}),
        ),
        ("mcp_search".into(), json!({"query":dirty})),
    ] {
        for width in [640.0, 1200.0] {
            let mut h = mcp::pending(&name, &args);
            h.rig.resize(width, 800.0);
            let row = mcp::target(&mut h);
            screen::reveal(&mut h.rig, row);
            mcp::prepared(&mut h);
            let feed = h.rig.desk().feed().expect("feed");
            let surface = feed.view().surface();
            let chunk = surface
                .shown_rows()
                .find(|r| r.id == row)
                .and_then(|r| r.chunk)
                .expect("prepared");
            for text in chunk.texts() {
                assert!(
                    text.origin.x >= 0.0
                        && text.origin.x + text.lines.size.w <= chunk.size().w + 0.5,
                    "text exceeds approval row: {:?} + {:?} in {:?}",
                    text.origin,
                    text.lines.size,
                    chunk.size()
                );
                assert!(
                    text.origin.y >= 0.0
                        && text.origin.y + text.lines.size.h <= chunk.size().h + 0.5
                );
            }
            let shown = screen::row(&mut h.rig, row).expect("bounded row");
            assert!(shown.has(mcp::EFFECT) && shown.has("Approve") && shown.has("Deny"));
            assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_some());
            assert_rests(&mut h.rig, "bounded MCP approval");
        }
    }
}

#[test]
fn an_unseen_mcp_label_replacement_cannot_be_approved_from_the_retained_chunk() {
    use ev_host::{Event, Pointer, PointerKind};
    use std::time::Duration;
    for paint_new in [false, true] {
        let mut h = mcp::pending(
            "mcp_select_tool",
            &json!({"tool":"lookup","server":"warehouse"}),
        );
        h.rig.resize(1200.0, 800.0);
        mcp::prepared(&mut h);
        let click = h.root_click();
        let shown = screen::row(&mut h.rig, click.hit.id).expect("old label");
        assert!(shown.has("lookup on warehouse"));
        let point = (
            shown.rect.x + click.hit.local.x,
            shown.rect.y + click.hit.local.y,
        );
        let pointer = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: point,
                button: Some(ev_host::Button::Left),
                clicks: 1,
                modifiers: ev_host::Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        h.rig
            .desk()
            .feed()
            .expect("feed")
            .view()
            .set_budget(Duration::ZERO, Duration::ZERO);
        h.rig.send(pointer(PointerKind::Moved));
        h.rig.send(pointer(PointerKind::Down));
        assert!(h.rig.script.frame(h.rig.window));
        mcp::replace(
            &mut h,
            "mcp_select_tool",
            &json!({"tool":"remove","server":"warehouse"}),
        );
        if paint_new {
            h.rig.send(Event::Visibility(true));
            assert!(h.rig.script.frame(h.rig.window));
            h.rig.pool.run_pending(usize::MAX);
            h.rig.send(Event::Visibility(true));
            assert!(h.rig.script.frame(h.rig.window));
            assert!(
                screen::row(&mut h.rig, click.hit.id)
                    .expect("new label")
                    .has("remove on warehouse")
            );
            assert_eq!(
                screen::hit_point(&mut h.rig, click.hit.id, Hit::Decide(true))
                    .expect("current hit"),
                point
            );
        }
        h.rig.send(pointer(PointerKind::Up));
        assert!(h.rig.script.frame(h.rig.window));
        let shown = screen::row(&mut h.rig, click.hit.id).expect("retained label");
        if paint_new {
            assert!(shown.has("remove on warehouse"));
            let gate = h.next();
            assert!(
                matches!(gate.command, Command::Decide { ref approval, approved:true, .. } if approval == "mcp")
            );
            let id = gate.finish(&mut h.rig, Ok(()));
            h.consumed(id);
        } else {
            assert!(shown.has("lookup on warehouse") && !shown.has("remove on warehouse"));
        }
        h.absence();
    }
}
