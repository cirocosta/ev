//! The turn header's Prompt control: it opens the right panel's Prompt
//! page with what `Hub::turn_prompt` returns for that turn.

use crate::common;

use common::Rig;
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn journal() -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    text.lines().take(10).collect::<Vec<_>>().join("\n")
}

fn click_prompt(rig: &mut Rig) {
    let (index, id) = {
        let feed = rig.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        let at = (0..rows.len())
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::Turn(_)))
            })
            .expect("a turn row");
        (at, rows.get(at).expect("row").id.0)
    };
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Prompt.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

/// Pumps until a node with `label` is on screen.
fn await_label(rig: &mut Rig, label: &str) {
    let started = std::time::Instant::now();
    while rig.center_of(label).is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the window never showed {label:?}"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn the_prompt_control_opens_the_panels_prompt_page_with_the_turns_prompt() {
    let mut rig = Rig::with_journal(&journal());
    assert!(rig.center_of("Prompt").is_none(), "no Prompt tab before");
    click_prompt(&mut rig);
    // the tab, then the blocks the data plane answered with
    await_label(&mut rig, "Prompt");
    await_label(&mut rig, "System instructions");
    await_label(&mut rig, "Instructions and skills");
    assert!(
        rig.center_of("Turn 1").is_some(),
        "the turn the page is for"
    );
    // another tab hides the page and the Prompt tab stays to come back to
    rig.click_label("Details");
    assert!(rig.center_of("System instructions").is_none());
    rig.pump();
    rig.click_label("Prompt");
    await_label(&mut rig, "System instructions");
}
