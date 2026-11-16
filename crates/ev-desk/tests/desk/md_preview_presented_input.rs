//! A pointer-up between acceptance and repaint still hits the old
//! presented row. It must not operate on the replacement at that index.

use std::fmt::Write as _;

use crate::common::Rig;
use crate::md_preview::{shown, toggle, with_file};
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Pointer, PointerKind, TextEvent};

fn hit(desk: &ev_desk::app::Desk, hit: Hit) -> Option<Point> {
    for row in desk.shown_preview()?.view.surface().shown_rows() {
        let Some(chunk) = row.chunk else { continue };
        let mut y = 1.0;
        while y < chunk.size().h {
            let mut x = 1.0;
            while x < chunk.size().w {
                if chunk.hit(Point::new(x, y)) == Some(hit.id()) {
                    return Some(Point::new(row.rect.x + x, row.rect.y + y));
                }
                x += 4.0;
            }
            y += 4.0;
        }
    }
    None
}

fn frame(rig: &mut Rig) {
    let before = rig.frames();
    rig.script.wake_pending();
    rig.pool.run_pending(usize::MAX);
    assert!(rig.script.frame(rig.window));
    assert_eq!(rig.frames(), before + 1, "exactly one frame, no pump");
}

fn pointer(rig: &mut Rig, kind: PointerKind, point: Point) {
    rig.send(Event::Pointer(
        Pointer::new(kind, (point.x, point.y))
            .with_button(Button::Left)
            .with_clicks(1),
    ));
}

fn replace(rig: &mut Rig, text: &str) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .document_mut();
    let len = doc.buffer().len();
    let cx = ev_edit::doc::Cx::default();
    doc.text_event_in(
        &TextEvent::CommitReplacing {
            text: text.into(),
            range: (0, len),
        },
        Some(0..len),
        &cx,
    );
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
}

fn replace_between_down_and_up(old: &str, new: &str, control: Hit, present: bool) -> Rig {
    let (mut rig, _bus) = with_file("README.md", old);
    toggle(&mut rig);
    shown(&mut rig);
    rig.settle("old control is presented", |desk| {
        hit(desk, control).is_some()
    });
    let point = hit(rig.desk(), control).expect("control");
    let old_id = rig.desk().shown_preview().expect("preview").document().ids[0];
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    replace(&mut rig, new);
    pointer(&mut rig, PointerKind::Down, point);
    frame(&mut rig);
    assert!(rig.desk().shown_preview().expect("preview").asking());
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    // this paints A and then accepts B; the requested repaint must not
    // run before the pointer-up that still belongs to A's presentation
    frame(&mut rig);
    let preview = rig.desk().shown_preview().expect("preview");
    assert_ne!(preview.document().ids[0], old_id, "B is installed");
    assert_eq!(
        preview
            .view
            .surface()
            .shown_rows()
            .next()
            .expect("presented A")
            .id,
        old_id
    );
    let stale = preview.view.surface().hit(point).expect("presented hit");
    assert_eq!(stale.id, old_id);
    assert_eq!(stale.hit, Some(control.id()));
    assert_eq!(stale.present, present);
    pointer(&mut rig, PointerKind::Up, point);
    frame(&mut rig);
    rig
}

#[test]
fn old_link_release_does_not_open_the_replacement_link() {
    let mut rig = replace_between_down_and_up(
        "[go](https://example.invalid/a)\n",
        "[go](https://example.invalid/b)\n",
        Hit::Link(0),
        false,
    );
    assert!(
        rig.opened().is_empty(),
        "the unseen replacement must not open"
    );
}

#[test]
fn moved_old_link_release_does_not_open_the_row_at_its_previous_index() {
    let mut rig = replace_between_down_and_up(
        "[go](https://example.invalid/a)\n",
        "[go](https://example.invalid/b)\n\n[go](https://example.invalid/a)\n",
        Hit::Link(0),
        true,
    );
    assert!(
        rig.opened().is_empty(),
        "a present row at another index is still stale input"
    );
}

fn diagram(prefix: &str) -> String {
    let mut text = String::from("```mermaid\nflowchart LR\n");
    for n in 0..30 {
        writeln!(text, "{prefix}{n} --> {prefix}{};", n + 1).expect("string");
    }
    text.push_str("```\n");
    text
}

#[test]
fn old_source_release_does_not_switch_the_replacement_diagram() {
    let mut rig = replace_between_down_and_up(&diagram("A"), &diagram("B"), Hit::Source, false);
    assert!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources()
            .is_empty()
    );
}

#[test]
fn old_pan_release_does_not_pan_the_replacement_diagram() {
    let mut rig = replace_between_down_and_up(&diagram("A"), &diagram("B"), Hit::Pan(true), false);
    assert!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .pans()
            .is_empty()
    );
}
