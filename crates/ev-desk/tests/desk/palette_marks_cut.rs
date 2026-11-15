//! A palette row with highlighted matches is cut with an ellipsis inside
//! the row's padding, as a row without a query is.

use crate::common;

use common::{Rig, calm};
use ev_desk::palette::Palette;
use ev_host::code;

fn texts(palette: &Palette) -> Vec<String> {
    (0..palette.len())
        .filter_map(|at| palette.row(at))
        .flat_map(|item| [item.label.clone(), item.detail.clone()])
        .collect()
}

#[test]
fn a_description_with_matches_stays_inside_the_palette_row() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('k', code::K);
    // "plan" matches the description of /plan, which is longer than the
    // room the row gives it
    rig.type_text("pl");
    rig.pump();
    let texts = texts(rig.desk().palette().expect("open"));
    assert!(texts.iter().any(|t| t.len() > 40), "a long description");
    // the panel is centered and 700 wide; a row pads 12 on each side
    let left = (common::WIDTH - 700.0) / 2.0;
    let right = left + 700.0 - 12.0;
    let geometry = rig.script.handler().geometry();
    let (mut shown, mut widest) = (0, 0.0f32);
    for i in 0..geometry.len() {
        let Some(node) = geometry.node(i) else {
            continue;
        };
        let (label, r) = (node.label(), node.rect());
        if label.len() > 1 && r.x > left && texts.iter().any(|t| t.contains(label)) {
            shown += 1;
            widest = widest.max(r.x + r.w);
        }
    }
    assert!(shown > 0, "the rows' text is drawn");
    assert!(
        widest <= right + 0.5,
        "the text reaches {widest}, past the row's padding at {right}"
    );
}
