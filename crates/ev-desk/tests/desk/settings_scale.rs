//! The Settings page's scale (Providers, a chat connection selected): the
//! navigation's rows are 32 tall with their words 12 inside their box;
//! every word of the column (title, labels, notes, section titles) starts
//! on one text edge; every box that holds words (a field, a filled
//! button, the selected row) starts one 12-point reading bleed left of
//! it; fields are 28 tall, 4 under their label and 16 apart; a section's
//! title is 12 above its rows and sections are 24 apart; the footer's
//! buttons end on the column's right edge with Save, the ink one, last;
//! a hairline edges the footer, or the strip, only while content lies
//! under it.
//! Nothing on the tab is amber: nothing on it waits for the reader.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::code;
use ev_ui::Role;

const BLEED: f32 = 12.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn providers() -> (tempfile::TempDir, Rig) {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.restored.sidebar_open = true;
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label("Providers");
    rig.settle("the provider answer", |d| {
        d.settings_consumed() >= before + 3
    });
    rig.click_label("Router");
    rig.pump();
    (dir, rig)
}

/// The rectangles of every node of `role` labelled `label`.
fn all(rig: &Rig, role: Role, label: &str) -> Vec<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.role() == role && n.label() == label)
        .map(|n| n.rect())
        .collect()
}

/// The rectangle of the last node of `role` labelled `label` (the
/// column's, where the navigation has the same words first).
fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    all(rig, role, label)
        .pop()
        .unwrap_or_else(|| panic!("no {role:?} {label:?}"))
}

#[test]
fn the_column_has_one_text_edge_and_its_boxes_hang_one_bleed_past_it() {
    let (_dir, rig) = providers();
    let mut off = Vec::new();
    // the navigation: list rows of 32, their words 12 inside
    let rows: Vec<Rect> = ["General", "Providers", "Defaults", "Shortcuts"]
        .iter()
        .map(|l| all(&rig, Role::ListItem, l)[0])
        .collect();
    for (r, label) in rows
        .iter()
        .zip(["General", "Providers", "Defaults", "Shortcuts"])
    {
        let words = all(&rig, Role::Label, label)[0];
        if !near(r.h, 32.0) || !near(r.x, rows[0].x) || !near(words.x, r.x + BLEED) {
            off.push(format!("nav {label}: row {r:?}, words at {}", words.x));
        }
    }
    for pair in rows.windows(2) {
        if !near(pair[1].y, pair[0].y + pair[0].h) {
            off.push(format!("nav rows apart: {pair:?}"));
        }
    }
    // the words of the column on one edge
    let edge = node(&rig, Role::Label, "Providers").x;
    for label in [
        "Manage model connections and authentication on each machine.",
        "Machine",
        "Changes apply to new work. Existing sessions keep their model.",
        "Connections",
        "Connection details",
        "Name",
        "API key (write only)",
        "Add a connection",
    ] {
        let r = node(&rig, Role::Label, label);
        if !near(r.x, edge) {
            off.push(format!("{label:?} at {} (edge {edge})", r.x));
        }
    }
    // the boxes one bleed left of it, fields and buttons 28 tall
    let left = edge - BLEED;
    let mut boxes = vec![
        ("Router", node(&rig, Role::ListItem, "Router")),
        ("alpha", node(&rig, Role::Button, "alpha")),
        (
            "Paste a key",
            node(&rig, Role::SecureTextField, "Paste a key"),
        ),
        ("Set key", node(&rig, Role::None, "Set key")),
        ("Automatic", node(&rig, Role::Button, "Automatic")),
        ("Add Codex", node(&rig, Role::None, "Add Codex")),
    ];
    for field in all(&rig, Role::TextField, "Use default") {
        boxes.push(("a field", field));
    }
    for (what, r) in &boxes {
        if !near(r.x, left) {
            off.push(format!("{what} box at {} (wanted {left})", r.x));
        }
        if *what != "Router" && !near(r.h, 28.0) {
            off.push(format!("{what} is {} tall", r.h));
        }
    }
    // the footer's buttons end where the fields end, Save last
    let right = node(&rig, Role::SecureTextField, "Paste a key");
    let right = right.x + right.w;
    let discard = node(&rig, Role::Button, "Discard edits");
    let reload = node(&rig, Role::Button, "Reload");
    let save = node(&rig, Role::None, "Save");
    let ordered = discard.x < reload.x && reload.x < save.x;
    if !ordered || !near(save.x + save.w, right) {
        off.push(format!(
            "footer {discard:?} {reload:?} {save:?}, column ends at {right}"
        ));
    }
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn fields_sections_and_rows_are_spaced_from_the_scale() {
    let (_dir, rig) = providers();
    let mut off = Vec::new();
    let mut gap = |what: &str, above: Rect, below: Rect, wanted: f32| {
        let got = below.y - (above.y + above.h);
        if !near(got, wanted) {
            off.push(format!("{what}: {got}, wanted {wanted}"));
        }
    };
    let fields = all(&rig, Role::TextField, "Use default");
    let name = node(&rig, Role::Label, "Name");
    gap("label to field", name, fields[0], 4.0);
    // a field's label, 4, the field, 16, the next field's label
    let labels: Vec<Rect> = [
        "Name",
        "Connection ID (stable; changing it affects references)",
        "API URL (HTTPS or loopback HTTP)",
        "Model IDs (comma-separated)",
        "API key (write only)",
    ]
    .iter()
    .map(|l| node(&rig, Role::Label, l))
    .collect();
    for pair in labels.windows(2) {
        // the label's own height between two labels' tops
        let field = Rect::new(pair[0].x, pair[0].y + pair[0].h + 4.0, 0.0, 28.0);
        gap("field to the next label", field, pair[1], 16.0);
    }
    let details = node(&rig, Role::Label, "Connection details");
    gap("section title to its rows", details, name, 12.0);
    let router = node(&rig, Role::ListItem, "Router");
    gap("sections", router, details, 24.0);
    let add = node(&rig, Role::Label, "Add a connection");
    let claude = node(&rig, Role::Button, "Add Claude");
    gap("adds title to its buttons", add, claude, 12.0);
    let codex = node(&rig, Role::ListItem, "Codex");
    gap("connection rows", codex, router, 4.0);
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn nothing_on_the_providers_tab_is_amber() {
    let (_dir, mut rig) = providers();
    // the sidebar beside the page has its own words that wait
    let page = rig.desk().sidebar_width();
    let amber: Vec<Rect> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| {
            let is =
                |p: Paint| matches!(p, Paint::Indexed { index, .. } if index.0 == role::ACCENT);
            is(i.fill_paint()) || (i.border_width() > 0.0 && is(i.border_paint()))
        })
        // a chunk's instances are in its own coordinates
        .map(|(i, slot)| {
            let r = i.rect();
            Rect::new(r.x + slot.offset[0], r.y + slot.offset[1], r.w, r.h)
        })
        .filter(|r| r.x >= page)
        .collect();
    assert_eq!(amber, Vec::<Rect>::new(), "an amber fill, glyph or edge");
}

/// The 1-point lines in the palette slot for lines right of the sidebar,
/// in window coordinates (a chunk's instances are in its own): those
/// under the strip and those above the footer, `(footer, strip)`.
fn hairlines(rig: &mut Rig) -> (usize, usize) {
    let page = rig.desk().sidebar_width();
    let ys: Vec<f32> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.glyph_slot().is_none() && near(i.rect().h, 1.0))
        .filter(|(i, _)| {
            matches!(i.fill_paint(), Paint::Indexed { index, .. } if index.0 == role::LINE)
        })
        .map(|(i, slot)| (i.rect().x + slot.offset[0], i.rect().y + slot.offset[1]))
        .filter(|&(x, _)| x >= page)
        .map(|(_, y)| y)
        .collect();
    let strip = 36.0;
    (
        ys.iter().filter(|&&y| y > strip).count(),
        ys.iter().filter(|&&y| y < strip).count(),
    )
}

#[test]
fn a_hairline_edges_the_footer_or_the_strip_only_while_content_lies_under_it() {
    let (_dir, mut rig) = providers();
    // at the top, content runs under the footer and none under the strip
    assert_eq!(hairlines(&mut rig), (1, 0), "(footer, strip) at the top");
    // at the end of the content, nothing lies under the footer and the
    // page lies under the strip
    for _ in 0..20 {
        rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
            ev_host::PointerKind::Moved,
            (700.0, 400.0),
        )));
        rig.pump();
        rig.send(ev_host::Event::Scroll(
            ev_host::Scroll::new((0.0, -400.0), ev_host::ScrollUnit::Pixels)
                .with_position((700.0, 400.0)),
        ));
        rig.pump();
    }
    rig.pump();
    assert_eq!(hairlines(&mut rig), (0, 1), "(footer, strip) at the end");
}
