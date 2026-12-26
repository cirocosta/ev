//! A feed's bottom edge may soften its ink without moving the clip or taking input.
use crate::common::{Rig, events::Journal, journal, rest::assert_rests};
use ev_draw::{color::Paint, geom::Rect, instance::Instance};
use ev_host::{Event, Scroll, ScrollPhase, ScrollUnit};
use ev_live::SessionKey;

const PARAGRAPH: &str = "A line of synthetic feed text.";
const CONTENT_CUT: f32 = 30.0;

pub(crate) fn drawn(rig: &mut Rig) {
    rig.settle("prepared feed rows", |desk| {
        let Some(feed) = desk.feed() else {
            return false;
        };
        feed.view().layout().is_some_and(|layout| {
            !layout.rows_in_view.is_empty() && !layout.needs_frame && layout.placeholders == 0
        })
    });
}

fn viewport(rig: &mut Rig) -> Rect {
    let view = rig.desk().feed().unwrap().view();
    view.presented_clip()
        .intersect(view.surface().shown_viewport())
}

fn is_fade(draw: &Instance, clip: [f32; 4], view: Rect) -> bool {
    let [x, y, w, h] = clip;
    draw.blur() > 0.0
        && (x - view.x).abs() < 0.01
        && (w - view.w).abs() < 0.01
        && (y + h - view.max().y).abs() < 0.01
        && h > 0.0
}

fn fade_count(rig: &Rig, view: Rect) -> usize {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(draw, slot)| is_fade(draw, slot.clip, view))
        .count()
}

fn paragraph_near_seam(rig: &mut Rig, bottom: f32) -> (u64, Rect) {
    let surface = rig.desk().feed().unwrap().view().surface();
    let row = surface
        .shown_rows()
        .filter(|row| {
            row.rect.y + CONTENT_CUT < bottom
                && row.chunk.is_some_and(|chunk| {
                    chunk
                        .texts()
                        .iter()
                        .any(|text| text.shaped.source() == Some(PARAGRAPH))
                })
        })
        .last()
        .expect("a prepared paragraph near the seam");
    (row.id, row.rect)
}

#[test]
fn a_crossing_row_fades_but_a_fully_visible_tail_does_not() {
    let response = format!("{PARAGRAPH}\n\n").repeat(24);
    let mut rig = Rig::with_journal(&journal(&[("first", &response), ("last", &response)]));
    drawn(&mut rig);
    rig.desk().feed().unwrap().follow_latest();
    rig.nudge();
    drawn(&mut rig);
    let clip = viewport(&mut rig);
    assert!(!clip.is_empty());
    assert_eq!(fade_count(&rig, clip), 0, "fully visible tail");
    let surface = rig.desk().feed().unwrap().view().surface_mut();
    let last = surface.shown_rows().last().unwrap();
    let (last_id, last_rect) = (last.id, last.rect);
    surface.scroll_by(last_rect.max().y - clip.max().y);
    rig.nudge();
    let touching = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .presented_rect(last_id)
        .unwrap();
    assert!((touching.max().y - clip.max().y).abs() < f32::EPSILON);
    assert_eq!(
        fade_count(&rig, clip),
        0,
        "a row ending exactly at the edge"
    );

    let (paragraph_id, paragraph) = paragraph_near_seam(&mut rig, clip.max().y);
    let scroll = clip.max().y - paragraph.y - CONTENT_CUT;
    rig.send(Event::Scroll(
        Scroll::new((0.0, scroll), ScrollUnit::Pixels)
            .with_position((clip.x + clip.w / 2.0, clip.max().y - 3.0)),
    ));
    rig.pump();
    let clip = viewport(&mut rig);
    let bottom = clip.max().y;
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .shown_rows()
            .any(|row| {
                row.id == paragraph_id
                    && row.chunk.is_some()
                    && (bottom - row.rect.y - CONTENT_CUT).abs() < 0.01
                    && row.rect.max().y > bottom
            }),
        "fixture must cut into the prepared paragraph"
    );
    assert_eq!(fade_count(&rig, clip), 1, "one band at the feed's edge");
    assert_rests(&mut rig, "scrolled feed with edge fade");

    let jump = rig.center_of("Jump to latest").unwrap();
    let draws: Vec<_> = rig.script.handler().presenter().0.resolved().collect();
    let fade = draws
        .iter()
        .position(|(draw, slot)| is_fade(draw, slot.clip, clip))
        .unwrap();
    assert!(
        (draws[fade].1.clip[3] - 18.0).abs() < 0.01,
        "a full-height feed has an 18-point ramp"
    );
    let draw = draws[fade].0;
    assert!((draw.blur() - 12.0).abs() < 0.01, "12-point blur");
    assert!(
        (draw.rect().y - (bottom - 6.0)).abs() < 0.01,
        "the quad begins six points above the seam"
    );
    assert_eq!(draw.fill_paint(), Paint::indexed(ev_ui::slot::BACKGROUND));
    assert!(
        draws[..fade].iter().any(|(draw, slot)| {
            draw.glyph_slot().is_some() && (slot.clip[1] + slot.clip[3] - bottom).abs() < 0.01
        }),
        "the cut row's text paints below the fade"
    );
    assert!(
        draws[fade + 1..].iter().any(|(draw, _)| {
            let rect = draw.rect();
            draw.glyph_slot().is_some() && (rect.w - 14.0).abs() < 0.5 && rect.contains(jump)
        }),
        "the floating chevron paints above the fade"
    );

    rig.click_label("Send a message, or / for commands");
    assert_eq!(fade_count(&rig, clip), 1, "fade active before resize");
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let draft = "First line\nSecond line\nThird line";
    rig.type_text(draft);
    assert_eq!(rig.composer_text(), draft);
    let grown = viewport(&mut rig);
    assert!(grown.max().y < clip.max().y, "typing grows the composer");
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_eq!(fade_count(&rig, grown), 1, "fade at the new edge");
    assert_eq!(fade_count(&rig, clip), 0, "no fade at the old edge");

    let jump = rig.center_of("Jump to latest").unwrap();
    rig.click(jump.x, jump.y);
    let clip = viewport(&mut rig);
    assert_eq!(fade_count(&rig, clip), 0, "jump returns to the hard tail");
}

#[test]
fn a_paragraph_gap_at_the_seam_does_not_fade() {
    let response = format!("{PARAGRAPH}\n\n").repeat(24);
    let mut rig = Rig::with_journal(&journal(&[("question", &response)]));
    drawn(&mut rig);
    rig.desk().feed().unwrap().follow_latest();
    rig.nudge();
    drawn(&mut rig);
    let clip = viewport(&mut rig);
    let bottom = clip.max().y;
    let (id, paragraph) = paragraph_near_seam(&mut rig, bottom);
    let to_gap = paragraph.y + 8.0 - bottom;

    // The first pose cuts the 16-point gap; the second cuts the same
    // prepared paragraph below its gap.
    let [gap_slots, content_slots] =
        [(to_gap, 8.0, 0), (16.0, 24.0, 1)].map(|(scroll, seam_offset, bands)| {
            rig.desk()
                .feed()
                .unwrap()
                .view()
                .surface_mut()
                .scroll_by(scroll);
            rig.nudge();
            drawn(&mut rig);
            let surface = rig.desk().feed().unwrap().view().surface();
            let row = surface.shown_rows().find(|row| row.id == id).unwrap();
            assert!(row.chunk.is_some() && row.rect.max().y > bottom);
            assert!((bottom - row.rect.y - seam_offset).abs() < 0.01);
            assert_eq!(
                fade_count(&rig, clip),
                bands,
                "seam at {seam_offset} points in the row"
            );
            rig.script.handler().stats().render.slot_bytes
        });
    assert!(gap_slots > 0);
    assert_eq!(
        gap_slots, content_slots,
        "the fade toggle keeps the slot count"
    );
}

#[test]
fn the_blank_footer_below_an_edited_files_card_does_not_fade() {
    use ev_desk::feed::{hit::Hit, paint::LABEL};
    use ev_desk::theme::space;
    use serde_json::json;

    let mut journal = Journal::new(json!({"cwd": "/w"}));
    journal.push(1, "turn.start", json!({"id": "edited"}));
    journal.push(
        2,
        "message",
        json!({"role": "assistant", "text": format!("{PARAGRAPH}\n\n").repeat(24)}),
    );
    journal.call(3, "edit", "edit_file", json!({"path": "/w/feed.txt"}),
        json!({"text": "Edited", "facts": {"edit": {"path": "/w/feed.txt", "added": 1, "removed": 1}}}));
    journal.push(4, "turn.end", json!({"id": "edited", "status": "done"}));
    let mut rig = Rig::with_journal(&journal.text());
    drawn(&mut rig);
    rig.desk().feed().unwrap().follow_latest();
    rig.nudge();
    drawn(&mut rig);
    let clip = viewport(&mut rig);
    let bottom = clip.max().y;
    let surface = rig.desk().feed().unwrap().view().surface_mut();
    let row = surface
        .shown_rows()
        .find(|row| {
            row.chunk
                .is_some_and(|c| c.hit_rect(Hit::ReviewEdits.id()).is_some())
        })
        .expect("prepared edited-files card");
    let (id, rect) = (row.id, row.rect);
    let card_end = rect.h - LABEL - space::S12;
    surface.scroll_by(rect.y + card_end + 6.0 - bottom);
    rig.nudge();
    drawn(&mut rig);
    let surface = rig.desk().feed().unwrap().view().surface_mut();
    let footer = surface.presented_rect(id).unwrap();
    assert!((bottom - footer.y - card_end - 6.0).abs() < 0.01);
    assert_eq!(fade_count(&rig, clip), 0, "seam below the painted card");

    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_by(-12.0);
    rig.nudge();
    drawn(&mut rig);
    assert_eq!(fade_count(&rig, clip), 1, "seam through the card");
}

/// Check both sides of an image's painted end without changing its row height.
pub(crate) fn assert_image_seam(rig: &mut Rig, id: u64, image: Rect, padding: f32) {
    let clip = viewport(rig);
    let mut image_end = image.max().y;
    for (offset, fades) in [(-padding / 2.0, 1), (padding / 2.0, 0)] {
        let scroll = image_end + offset - clip.max().y;
        rig.desk()
            .feed()
            .unwrap()
            .view()
            .surface_mut()
            .scroll_by(scroll);
        rig.nudge();
        drawn(rig);
        let surface = rig.desk().feed().unwrap().view().surface();
        let row = surface.shown_rows().find(|row| row.id == id).unwrap();
        assert!(row.chunk.is_some() && row.rect.max().y > clip.max().y);
        image_end -= scroll;
        assert!((row.rect.max().y - image_end - padding).abs() < 1.0);
        assert_eq!(
            fade_count(rig, clip),
            fades,
            "seam {offset:+} points from image end"
        );
    }
}

#[test]
fn a_partially_visible_pane_fades_only_inside_its_inherited_clip() {
    let response = format!("{PARAGRAPH}\n\n").repeat(24);
    let text = journal(&[("first", &response), ("last", &response)]);
    let short = journal(&[("question", "short reply")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &short), ("gamma", &short)]);
    let owner = rig.desk().active_key().unwrap().clone();
    for id in ["beta", "gamma"] {
        let origin = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(origin, &SessionKey::new("alpha", id));
    }
    rig.desk().open_session(&owner);
    rig.resize(1000.0, 700.0);
    drawn(&mut rig);
    rig.desk().feed().unwrap().follow_latest();
    rig.nudge();
    drawn(&mut rig);
    let before_pan = viewport(&mut rig);

    rig.send(Event::Scroll(
        Scroll::new((-60.0, 0.0), ScrollUnit::Pixels)
            .with_position((before_pan.x + before_pan.w / 2.0, before_pan.y + 24.0))
            .with_phase(ScrollPhase::Began),
    ));
    rig.pump();
    assert_eq!(rig.desk().active_key(), Some(&owner));

    let bottom = viewport(&mut rig).max().y;
    let (paragraph_id, paragraph) = paragraph_near_seam(&mut rig, bottom);
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_by(paragraph.y + CONTENT_CUT - bottom);
    rig.nudge();
    drawn(&mut rig);

    let clip = viewport(&mut rig);
    let surface = rig.desk().feed().unwrap().view().surface();
    let full = surface.shown_viewport();
    assert!(
        !clip.is_empty() && clip.x > full.x && clip.w < full.w,
        "pan must partially clip the feed: {clip:?} vs {full:?}"
    );
    let bottom = clip.max().y;
    assert!(
        surface.shown_rows().any(|row| {
            row.id == paragraph_id
                && row.chunk.is_some()
                && (bottom - row.rect.y - CONTENT_CUT).abs() < 0.01
                && row.rect.max().y > bottom
                && !row.rect.intersect(clip).is_empty()
        }),
        "fixture must show a real cut row in the panned pane"
    );
    assert_eq!(
        (fade_count(&rig, clip), fade_count(&rig, full)),
        (1, 0),
        "expected a band at the effective clip {clip:?}, not the full viewport {full:?}"
    );
}

#[test]
fn a_short_feed_keeps_its_edge_clear() {
    let mut rig = Rig::with_journal(&journal(&[("question", "short reply")]));
    drawn(&mut rig);
    let clip = viewport(&mut rig);
    assert!(!clip.is_empty());
    assert_eq!(fade_count(&rig, clip), 0);
}
