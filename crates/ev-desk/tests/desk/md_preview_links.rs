//! A preview's links and search: a `#heading` link scrolls to its
//! heading, web and mail links go to the host, every other link shows
//! its text and does nothing; Cmd-F searches the preview's rows in the
//! feed's find bar.

use crate::common;
use crate::md_preview::{painted, shown, toggle, with_file};

use common::Rig;
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Key, Modifiers, code};

/// The window points of the hit region `hit` in the preview's rows in
/// view, found by probing each chunk on a grid.
fn hit_points(rig: &mut Rig, hit: Hit) -> Vec<Point> {
    let preview = rig.desk().shown_preview().expect("a preview");
    let mut out = Vec::new();
    for row in preview.view.surface().shown_rows() {
        let Some(chunk) = row.chunk else { continue };
        let size = chunk.size();
        let mut y = 1.0;
        while y < size.h {
            let mut x = 1.0;
            while x < size.w {
                if chunk.hit(Point::new(x, y)) == Some(hit.id()) {
                    out.push(Point::new(row.rect.x + x, row.rect.y + y));
                }
                x += 4.0;
            }
            y += 4.0;
        }
    }
    out
}

fn document() -> String {
    use std::fmt::Write as _;
    let mut text = String::from(
        "# Guide\n\nSee [Install](#install), [the site](https://example.com/a), \
         [mail](mailto:me@example.com), [a file](docs/a.md) and [js](javascript:x).\n\n",
    );
    for n in 0..60 {
        let _ = write!(text, "Paragraph {n} of the guide.\n\n");
    }
    text.push_str("## Install\n\nRun the installer.\n\n");
    for n in 0..40 {
        let _ = write!(text, "After {n}.\n\n");
    }
    text
}

#[test]
fn a_heading_link_scrolls_and_web_and_mail_links_go_to_the_host() {
    let (mut rig, _bus) = with_file("guide.md", &document());
    toggle(&mut rig);
    shown(&mut rig);
    // the spans of the first paragraph: five links, two inert
    for (span, live) in [(0, true), (1, true), (2, true), (3, false), (4, false)] {
        let found = !hit_points(&mut rig, Hit::Link(span)).is_empty();
        assert_eq!(found, live, "span {span} responds: {live}");
    }
    let web = hit_points(&mut rig, Hit::Link(1))[0];
    rig.click(web.x, web.y);
    let mail = hit_points(&mut rig, Hit::Link(2))[0];
    rig.click(mail.x, mail.y);
    assert_eq!(
        rig.opened(),
        ["https://example.com/a", "mailto:me@example.com"],
        "web and mail links reach the system"
    );
    let heading = hit_points(&mut rig, Hit::Link(0))[0];
    rig.click(heading.x, heading.y);
    rig.pump();
    // the heading is the top piece; "Install" is on line 124 (from 0)
    let top = rig
        .desk()
        .shown_preview()
        .and_then(ev_desk::md_preview::MdPreview::top_line);
    assert_eq!(top, Some(124));
    rig.nudge();
    assert!(painted(&mut rig).first().is_some_and(|t| t == "Install"));
    assert!(rig.desk().shown_preview().is_some(), "still the preview");
}

#[test]
fn cmd_f_searches_the_companion_previews_rows() {
    let (mut rig, _bus) = with_file("guide.md", &document());
    rig.click_label("Open Preview");
    rig.settle("companion is ready", |desk| {
        desk.shown_preview().is_some_and(|p| p.drawn())
    });
    rig.cmd('f', code::F);
    assert!(rig.rect_of("Find in preview").is_some());
    assert!(
        rig.desk()
            .shown_preview_mut()
            .is_some_and(|p| p.search().is_some()),
        "the preview's search, not the conversation's"
    );
    rig.type_text("installer");
    rig.settle("the scan is taken", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && s.set().len() == 1)
    });
    // it went to the match: the paragraph under the heading shows
    rig.pump();
    assert!(
        painted(&mut rig).iter().any(|t| t == "Run the installer."),
        "the match is in view"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(
        rig.desk()
            .shown_preview_mut()
            .is_some_and(|p| p.search().is_none()),
        "Esc closes the bar"
    );
    assert!(rig.desk().shown_preview().is_some());
}
