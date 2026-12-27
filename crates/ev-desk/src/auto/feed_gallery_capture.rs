//! The same native showcase users open, with geometry and face assertions.

use std::path::Path;
use std::time::{Duration, Instant};

use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, TextEvent, code,
};
use ev_live::{RowBody, row::model::ToolState};

use super::offscreen::Window;
use crate::feed::hit::Hit;
use crate::theme::SANS;

#[test]
fn feed_showcase_matches_the_native_grid_and_type() {
    let captures = std::env::var_os("EV_FEED_SHOWCASE_CAPTURE").map(std::path::PathBuf::from);
    for (theme, dark) in [("light", false), ("dark", true)] {
        for (pane, width) in [("wide", 880), ("narrow", 390)] {
            let target = captures
                .as_ref()
                .map(|dir| dir.join(format!("{theme}-{pane}")));
            if let Some(dir) = &target {
                std::fs::create_dir_all(dir).unwrap();
            }
            let setup = crate::feed_gallery::setup();
            let keys = setup.open.clone();
            let mut window = Window::new(setup, width, 820, dark);
            assert!(window.desk().compact(), "the showcase starts in Compact");
            let target = target.as_deref();
            let open = |window: &mut Window, index: usize, label| {
                let shortcuts = [
                    ('1', code::DIGIT_1),
                    ('2', code::DIGIT_2),
                    ('3', code::DIGIT_3),
                    ('4', code::DIGIT_4),
                    ('5', code::DIGIT_5),
                ];
                select(
                    window,
                    label,
                    &keys[index],
                    (pane == "narrow").then_some(shortcuts[index]),
                );
            };

            open(&mut window, 0, "Review");
            let review_groups = review(&mut window, target);

            open(&mut window, 1, "Edit & test");
            let [outer, first, retry] = work(&mut window);
            let calls = tools(&mut window);
            assert_eq!(calls.len(), 4);
            assert!(folded(&mut window, outer));
            assert_failure_signal(&mut window, outer);
            save(&mut window, target, "edit-collapsed");
            click_fold(&mut window, outer);
            assert_failure_signal(&mut window, first);
            assert!(!folded(&mut window, first));
            assert!(!folded(&mut window, retry));
            click_fold(&mut window, retry);
            assert!(folded(&mut window, retry));
            assert!(painted(&mut window, calls[0], "Wrote"));
            click_fold(&mut window, calls[1]);
            assert!(!visible_text(&mut window, "ok   whitespace-only input"));
            assert_output_edge(&mut window, calls[1], "Expected 0; got 1");
            save(&mut window, target, "edit-failed");
            click_fold(&mut window, retry);
            assert!(painted(&mut window, calls[3], "Ran"));
            save(&mut window, target, "edit-retried");
            assert!(!visible_text(&mut window, "ok   whitespace-only input"));
            click_fold(&mut window, calls[3]);
            assert!(visible_text(&mut window, "Expected 0; got 1"));
            assert!(visible_text(&mut window, "ok   whitespace-only input"));
            save(&mut window, target, "edit-output");
            click_fold(&mut window, first);
            assert!(!visible_text(&mut window, "Expected 0; got 1"));
            assert!(visible_text(&mut window, "ok   whitespace-only input"));
            click_fold(&mut window, first);
            assert!(visible_text(&mut window, "Expected 0; got 1"));

            open(&mut window, 2, "Running");
            let outer = groups(&mut window)[0];
            assert_eq!(status(&mut window, outer), (true, 0, 3));
            assert!(
                window
                    .desk()
                    .feed()
                    .unwrap()
                    .snapshot()
                    .rows
                    .iter()
                    .any(|row| {
                        row.id.0 == outer
                            && matches!(&*row.body, RowBody::Group(head)
                    if head.preview.as_deref() == Some("make check-index"))
                    })
            );
            if pane == "wide" {
                assert!(painted(&mut window, outer, "make check-index"));
            }
            save(&mut window, target, "running-collapsed");
            click_fold(&mut window, outer);
            let last = groups(&mut window)[2];
            assert_eq!(status(&mut window, last), (true, 0, 2));
            assert!(!folded(&mut window, last));
            let live_calls = tools(&mut window);
            assert_eq!(live_calls.len(), 3);
            assert_eq!(
                tool_states(&mut window),
                [ToolState::Done, ToolState::Done, ToolState::Running]
            );
            save(&mut window, target, "running");
            assert!(painted(&mut window, live_calls[2], "Starting"));
            if pane == "wide" {
                assert!(painted(&mut window, live_calls[2], "make check-index"));
            }

            open(&mut window, 3, "Steered");
            let [outer, note] = groups(&mut window).try_into().expect("outer and inner");
            assert_eq!(status(&mut window, outer), (false, 1, 3));
            click_fold(&mut window, outer);
            assert!(!folded(&mut window, note));
            let skipped = tools(&mut window)[2];
            assert_eq!(
                tool_states(&mut window),
                [ToolState::Done, ToolState::Failed, ToolState::Skipped]
            );
            let skip = if pane == "narrow" {
                "skipped"
            } else {
                "skipped for new input"
            };
            save(&mut window, target, "steered");
            assert!(painted(&mut window, skipped, skip));

            open(&mut window, 4, "Prose");
            assert_eq!(groups(&mut window), [] as [u64; 0]);
            assert!(visible_text(&mut window, "The difference matters"));
            prose_faces(&mut window);
            save(&mut window, target, "prose");
            answer_menu(&mut window, target);

            open(&mut window, 0, "Review");
            assert_eq!(work(&mut window), review_groups);
            let [outer, note, sibling] = review_groups;
            assert!(!folded(&mut window, outer));
            assert!(!folded(&mut window, note));
            assert!(folded(&mut window, sibling));
            click_fold(&mut window, outer);
            toggle_compact(&mut window);
            assert!(!window.desk().compact());
            assert!(!folded(&mut window, outer));
            assert!(!folded(&mut window, note));
            assert!(folded(&mut window, sibling));
            assert!(!visible_text(&mut window, "gallery-guide.md"));
            click_fold(&mut window, sibling);
            assert!(visible_text(&mut window, "gallery-guide.md"));
            save(&mut window, target, "review-both-requests");
            toggle_compact(&mut window);
            assert!(window.desk().compact());
            assert!(folded(&mut window, outer));
            assert!(!visible_text(&mut window, "gallery-guide.md"));
            click_fold(&mut window, outer);
            assert!(!folded(&mut window, note));
            assert!(!folded(&mut window, sibling));
            assert!(visible_text(&mut window, "gallery-guide.md"));
        }
    }
}

fn select(
    window: &mut Window,
    title: &str,
    key: &ev_live::SessionKey,
    shortcut: Option<(char, u16)>,
) {
    let wait = |window: &mut Window, ready: fn(&mut Window, &str) -> bool, value: &str| {
        let end = Instant::now() + Duration::from_secs(6);
        while !ready(window, value) {
            assert!(Instant::now() < end, "did not present {value:?}");
            window.draw();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    if window.desk().active_key() != Some(key) {
        wait(
            window,
            |w, label| {
                w.script
                    .handler()
                    .geometry()
                    .iter()
                    .any(|node| node.label() == label)
            },
            title,
        );
        // the geometry includes tabs outside the strip's visible clip.
        if let Some((digit, code)) = shortcut {
            key_press(window, Key::char(digit), code, Modifiers::META);
        } else {
            window.click(title);
        }
    }
    wait(
        window,
        |w, id| {
            let desk = w.desk();
            desk.active_key().is_some_and(|key| key.id.as_ref() == id)
                && desk.feed().is_some_and(|feed| {
                    feed.snapshot()
                        .rows
                        .iter()
                        .any(|row| matches!(&*row.body, RowBody::Turn(_)))
                })
        },
        &key.id,
    );
    window.draw();
}

fn key_press(window: &mut Window, key: Key, code: u16, modifiers: Modifiers) {
    window.send(Event::Key(
        KeyEvent::new(KeyState::Down, key)
            .with_code(code)
            .with_modifiers(modifiers),
    ));
    window.draw();
}

fn toggle_compact(window: &mut Window) {
    key_press(window, Key::char('k'), code::K, Modifiers::META);
    assert!(window.desk().palette().is_some());
    window.send(Event::Text(
        TextEvent::Commit("toggle compact".into()),
        ev_host::Time::default(),
    ));
    window.draw();
    assert_eq!(
        window.desk().palette().unwrap().row(0).unwrap().label,
        "Toggle Compact"
    );
    key_press(window, Key::Enter, code::RETURN, Modifiers::NONE);
}

fn groups(window: &mut Window) -> Vec<u64> {
    window
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .filter_map(|row| matches!(&*row.body, RowBody::Group(_)).then_some(row.id.0))
        .collect()
}

fn work(window: &mut Window) -> [u64; 3] {
    groups(window).try_into().expect("outer and two requests")
}

fn tools(window: &mut Window) -> Vec<u64> {
    window
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .filter_map(|row| matches!(&*row.body, RowBody::Tool(_)).then_some(row.id.0))
        .collect()
}

fn tool_states(window: &mut Window) -> Vec<ToolState> {
    window
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(line) => Some(line.state),
            _ => None,
        })
        .collect()
}

fn status(window: &mut Window, id: u64) -> (bool, u32, u32) {
    window
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Group(head) if row.id.0 == id => Some((head.running, head.failed, head.calls)),
            _ => None,
        })
        .expect("activity status")
}

fn folded(window: &mut Window, id: u64) -> bool {
    window.desk().feed().unwrap().view().surface().is_folded(id)
}

fn painted(window: &mut Window, id: u64, prefix: &str) -> bool {
    window
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .any(|row| {
            row.id == id
                && row.chunk.is_some_and(|chunk| {
                    chunk
                        .texts()
                        .iter()
                        .any(|text| text.shaped.source().is_some_and(|s| s.starts_with(prefix)))
                })
        })
}

fn visible_text(window: &mut Window, text: &str) -> bool {
    window
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .filter_map(|row| row.chunk)
        .flat_map(ev_draw::chunk::Chunk::texts)
        .any(|placed| placed.shaped.source().is_some_and(|s| s.contains(text)))
}

fn assert_output_edge(window: &mut Window, call: u64, line: &str) {
    let feed = window.desk().feed().unwrap();
    let output = feed
        .snapshot()
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Output(chunk) if chunk.text().contains(line) => Some(row.id.0),
            _ => None,
        })
        .expect("recorded output");
    let surface = feed.view().surface();
    let x_of = |id, text: &str| {
        let row = surface.shown_rows().find(|row| row.id == id)?;
        let text = row
            .chunk?
            .texts()
            .iter()
            .find(|p| p.shaped.source().is_some_and(|s| s.contains(text)))?;
        Some(row.rect.x + text.origin.x)
    };
    let call_x = x_of(call, "Ran").expect("painted shell verb");
    let output_x = x_of(output, line).expect("painted result");
    assert!(
        (call_x - output_x).abs() < 0.51,
        "verb: {call_x}, output: {output_x}"
    );
}

// pixel bounds round inward and saturate at zero.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn assert_failure_signal(window: &mut Window, id: u64) {
    if painted(window, id, "1 call failed") {
        return;
    }
    // if the count does not fit, the row still paints a red alert icon.
    let desk = window.desk();
    let surface = desk.feed().unwrap().view().surface();
    let rect = surface.shown_rows().find(|row| row.id == id).unwrap().rect;
    let scale = desk.cx.scale;
    let pixels = window.pixels();
    let width = pixels.width as usize;
    let x = ((rect.x * scale).ceil() as usize)..(((rect.x + rect.w) * scale) as usize).min(width);
    let y = ((rect.y * scale).ceil() as usize)
        ..(((rect.y + rect.h) * scale) as usize).min(pixels.height as usize);
    assert!(
        y.into_iter().any(|row| {
            pixels.bgra[(row * width + x.start) * 4..(row * width + x.end) * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .any(|bgra| {
                    bgra[2] > bgra[1].saturating_add(24) && bgra[2] > bgra[0].saturating_add(16)
                })
        }),
        "missing failure signal in {id}"
    );
}

fn click_fold(window: &mut Window, id: u64) {
    let feed = window.desk().feed().unwrap();
    let surface = feed.view().surface();
    let row = surface
        .shown_rows()
        .find(|row| row.id == id)
        .expect("shown fold");
    let hit = row
        .chunk
        .unwrap()
        .hit_rect(Hit::Fold.id())
        .expect("fold target");
    // choose the trailing end of the row, where commentary puts its controls.
    let point = (
        row.rect.x + hit.x + hit.w - 12.0,
        row.rect.y + hit.y + hit.h / 2.0,
    );
    window.click_at(point);
}

fn save(window: &mut Window, dir: Option<&Path>, name: &str) {
    if let Some(dir) = dir {
        // keyboard tab switches can leave the pointer over the next feed.
        window.send(Event::Pointer(Pointer::new(PointerKind::Moved, (2.0, 2.0))));
        window.draw();
        window.save(dir, name);
    }
}

fn review(window: &mut Window, target: Option<&Path>) -> [u64; 3] {
    let [outer, note, sibling] = work(window);
    let calls = tools(window);
    assert_eq!(calls.len(), 3);
    assert!(folded(window, outer));
    assert!(!painted(window, note, "I’ll compare"));
    save(window, target, "review-collapsed");
    click_fold(window, outer);
    assert!(painted(window, note, "I’ll compare"));
    assert!(painted(window, note, "2 calls"));
    assert!(!folded(window, note));
    assert!(!folded(window, sibling));
    assert!(painted(window, calls[0], "Read"));
    save(window, target, "review-activity");
    click_fold(window, sibling);
    assert!(folded(window, sibling));
    click_fold(window, note);
    assert!(!painted(window, calls[0], "Read"));
    click_fold(window, note);
    assert!(!painted(window, calls[2], "Read"));
    let desk = window.desk();
    let (regular, medium) = (
        desk.cx.shaper.font(SANS, 400, false),
        desk.cx.shaper.font(SANS, 500, false),
    );
    assert_ne!(regular, medium);
    let surface = desk.feed().unwrap().view().surface();
    let label = |id| {
        let row = surface.shown_rows().find(|row| row.id == id).unwrap();
        let text = &row.chunk.unwrap().texts()[0];
        let glyph = &text.shaped.glyphs()[0];
        (
            row.rect.x + text.origin.x,
            glyph.font,
            text.shaped.style(glyph.run).size,
        )
    };
    let (a, summary, summary_size) = label(outer);
    let (b, commentary, commentary_size) = label(note);
    let (c, tool, tool_size) = label(calls[0]);
    for offset in [b - a, c - b] {
        assert!((offset - 24.0).abs() < 0.51, "indent: {offset}");
    }
    assert_eq!((summary, commentary, tool), (medium, regular, regular));
    assert_eq!(
        (summary_size, commentary_size, tool_size),
        (13.0, 13.0, 13.0)
    );
    save(window, target, "review-request");
    click_fold(window, outer);
    click_fold(window, outer);
    assert!(!folded(window, note));
    assert!(folded(window, sibling));
    [outer, note, sibling]
}

fn answer_menu(window: &mut Window, target: Option<&Path>) {
    let at = window
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .filter_map(|row| Some((row.rect, row.chunk?)))
        .find_map(|(rect, chunk)| {
            let text = chunk.texts().iter().find(|t| {
                t.selection_start.is_some()
                    && t.shaped
                        .source()
                        .is_some_and(|s| s.starts_with("Use the original"))
            })?;
            Some((rect.x + text.origin.x + 6.0, rect.y + text.origin.y + 6.0))
        })
        .expect("visible answer paragraph");
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(
            Pointer::new(kind, at)
                .with_button(Button::Right)
                .with_clicks(1),
        ));
        window.draw();
    }
    let geometry = window.script.handler().geometry();
    for label in ["Copy Answer", "Show in Transcript", "Fork from This Answer"] {
        assert!(
            geometry.iter().any(|node| node.label() == label),
            "missing {label}"
        );
    }
    if let Some(dir) = target {
        window.save(dir, "prose-menu");
    }
    window.click_at((2.0, 90.0));
}

fn prose_faces(window: &mut Window) {
    let desk = window.desk();
    let shaper = desk.cx.shaper.as_ref();
    let regular = shaper.font(SANS, 400, false);
    let semibold = shaper.font(SANS, 600, false);
    let italic = shaper.font(SANS, 400, true);
    let bold_italic = shaper.font(SANS, 600, true);
    let mono = crate::theme::Styles::new(shaper).fonts.mono;
    let faces = [regular, semibold, italic, mono];
    for (i, font) in faces.iter().enumerate() {
        assert!(!faces[..i].contains(font), "face {i} should be distinct");
    }
    // the bundled family has one italic face; the shaper matches slant first.
    assert_eq!(bold_italic, italic);
    let surface = desk.feed().unwrap().view().surface();
    let answer = surface
        .shown_rows()
        .filter_map(|row| row.chunk)
        .find(|chunk| {
            chunk.texts().iter().any(|text| {
                text.shaped
                    .source()
                    .is_some_and(|s| s.starts_with("Use the original"))
            })
        })
        .expect("styled assistant answer");
    for (span, font) in [
        ("Use the", regular),
        ("original", semibold),
        ("preview", italic),
        ("snapshot", bold_italic),
        ("catalog.db", mono),
    ] {
        let (text, range) = answer
            .texts()
            .iter()
            .find_map(|text| {
                let start = text.shaped.source()?.find(span)?;
                Some((text, start..start + span.len()))
            })
            .unwrap_or_else(|| panic!("missing prose span {span:?}"));
        let mut glyphs = text
            .shaped
            .glyphs()
            .iter()
            .filter(|g| range.contains(&(g.cluster as usize)))
            .peekable();
        assert!(glyphs.peek().is_some(), "no glyphs for {span:?}");
        for glyph in glyphs {
            assert_eq!(glyph.font, font, "wrong face for {span:?}");
        }
    }
}
