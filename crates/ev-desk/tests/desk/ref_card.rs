//! Hovering a shell reference of an answer (`ev:ref/...`) that the server
//! resolved shows the call's command under the pointer; leaving it hides
//! the card.

use crate::common;

use common::Rig;
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Event, Modifiers, Pointer, PointerKind};
use ev_live::RowBody;
use ev_live::row::model::LinkTarget;

const REFS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ev-live/tests/fixtures/refs.jsonl"
);

fn move_to(rig: &mut Rig, at: Point) {
    rig.send(Event::Pointer(Pointer {
        kind: PointerKind::Moved,
        position: (at.x, at.y),
        button: None,
        clicks: 0,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

fn labeled(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == text)
}

#[test]
fn hovering_a_shell_reference_shows_the_command_it_cites() {
    let journal = std::fs::read_to_string(REFS).expect("the refs fixture");
    let mut rig = Rig::with_journal(&journal);
    rig.pump();
    // the answer's span that cites a call, and that call's command
    let (row_id, span, command) =
        {
            let feed = rig.desk().feed().expect("feed");
            let rows = &feed.snapshot().rows;
            let (row_id, span, call) =
                rows.iter()
                    .find_map(|r| match &*r.body {
                        RowBody::Text(t) => t.spans.iter().enumerate().find_map(|(n, s)| {
                            match s.target.as_deref() {
                                Some(LinkTarget::Shell {
                                    row: Some(call), ..
                                }) => Some((r.id.0, n, call.0)),
                                _ => None,
                            }
                        }),
                        _ => None,
                    })
                    .expect("a resolved shell reference");
            let command = rows
                .iter()
                .find(|r| r.id.0 == call)
                .and_then(|r| match &*r.body {
                    RowBody::Tool(tool) => Some(tool.hint.to_string()),
                    _ => None,
                })
                .expect("the cited call");
            (row_id, span, command)
        };
    // where the span is drawn
    let at = {
        let feed = rig.desk().feed().expect("feed");
        let surface = feed.view().surface();
        let row = surface
            .shown_rows()
            .find(|r| r.id == row_id)
            .expect("the answer is in view");
        let chunk = row.chunk.expect("prepared");
        let hit = Hit::Link(u32::try_from(span).expect("small")).id();
        let mut found = None;
        let size = chunk.size();
        let (mut x, mut y) = (1.0, 1.0);
        'probe: while y < size.h {
            while x < size.w {
                if chunk.hit(Point::new(x, y)) == Some(hit) {
                    found = Some(Point::new(row.rect.x + x, row.rect.y + y));
                    break 'probe;
                }
                x += 2.0;
            }
            x = 1.0;
            y += 2.0;
        }
        found.expect("the reference's hit region")
    };
    let card = format!("$ {command}");
    assert!(!labeled(&rig, &card), "no card before the hover");
    move_to(&mut rig, at);
    assert!(labeled(&rig, &card), "the card names the command: {card}");
    // off the link, the card goes
    move_to(&mut rig, Point::new(at.x, at.y + 400.0));
    assert!(!labeled(&rig, &card));
}
