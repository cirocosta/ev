//! The Markdown preview of a file tab: a read-only rendering of the
//! editor's text, unsaved edits included, on the feed's surface with the
//! feed's rows; how it opens, how it follows edits, and where it lands.

use crate::common;

use std::fmt::Write as _;
use std::time::Duration;

use common::{Bus, Rig, journal_titled};
use ev_desk::file_tabs::FileMode;
use ev_desk::md_preview::{MdPreview, PreviewRow};
use ev_desk::panes::Resource;
use ev_desk::views::Body;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, TextEvent, code};
use ev_live::RowBody;
use ev_live::row::model::BlockKind;
use ev_ui::surface::RowList as _;

/// A rig with `path` open in a file tab and loaded with `text`.
pub fn with_file(path: &str, text: &str) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Docs", &[("hi", "hello")]));
    rig.desk().open_file(path, 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, text);
    (rig, bus)
}

/// Answers the read `n` with `text` and waits until the tab took it.
pub fn load(rig: &mut Rig, bus: &Bus, n: usize, text: &str) {
    let before = rig.desk().documents_consumed();
    bus.answer_read(n, Ok((text, "v1")));
    rig.settle("the file is loaded", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

/// Exercise the legacy in-tab rendering used by the geometry probes.
pub fn toggle(rig: &mut Rig) {
    rig.desk().toggle_file_preview();
    rig.nudge();
}

pub(super) fn wait_for_draw(rig: &mut Rig, what: &str) {
    rig.settle(what, |desk| {
        desk.shown_preview().is_some_and(MdPreview::drawn)
    });
}

#[test]
fn the_command_palette_opens_and_returns_from_a_preview_without_its_binding() {
    let keymap = ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.file_preview":null}"#)).unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &journal_titled("Docs", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("notes.md", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, "# Notes\n");
    let editor = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(editor));

    rig.cmd('k', code::K);
    rig.type_text("Open Preview");
    rig.enter(false);
    let preview = rig.desk().views().shown.unwrap();
    assert_eq!(rig.desk().preview_source(preview), Some(editor));

    rig.cmd('k', code::K);
    rig.type_text("Open Preview");
    rig.enter(false);
    assert_eq!(rig.desk().views().shown, Some(editor));
}

#[test]
fn a_companion_retries_the_source_read_without_losing_its_line() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Docs", &[("hi", "hello")]));
    rig.desk().open_file_as("notes.md", 3, true);
    rig.settle("source read", |_| bus.file_calls().len() == 1);
    let companion = rig.desk().views().shown;
    let count = rig.desk().views().len();
    bus.answer_read(
        0,
        Err(ev_live::FileReadError::Failed(ev_live::RequestError::new(
            "connection reset",
        ))),
    );
    rig.settle("failed source read", |desk| desk.documents_consumed() > 0);
    rig.pump();
    rig.click_label("Retry");
    rig.settle("retry read", |_| bus.file_calls().len() == 2);
    let text = "# Notes\n\nParagraph.\n\n".to_owned() + &"More text.\n\n".repeat(80);
    load(&mut rig, &bus, 1, &text);
    rig.settle("preview ready at the linked line", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && p.top_line() == Some(2))
    });
    assert_eq!(rig.desk().views().shown, companion);
    assert_eq!(rig.desk().views().len(), count);
    assert_eq!(bus.file_calls().len(), 2);
}

#[test]
fn review_reopen_keeps_saved_preview_during_read_failure_and_retry() {
    let (mut rig, bus) = with_file("notes.md", "Saved while waiting\n");
    let original = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "saved preview paints");
    rig.desk().close_view(original);
    rig.nudge();
    assert!(rig.desk().views().get(original).is_none());
    rig.desk().open_file("notes.md", 0);
    let reopened = rig.desk().views().shown.unwrap();
    rig.settle("reopened read held", |_| bus.file_calls().len() == 2);
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    rig.pump();
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Saved while waiting"))
    );
    assert_eq!(rig.desk().preview_source(preview), None);

    let before = rig.desk().documents_consumed();
    bus.answer_read(
        1,
        Err(ev_live::FileReadError::Failed(ev_live::RequestError::new(
            "connection reset",
        ))),
    );
    rig.settle("reopened read failed", |desk| {
        desk.documents_consumed() > before
    });
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Saved while waiting"))
    );
    rig.click_label("Retry");
    rig.settle("retry held", |_| bus.file_calls().len() == 3);
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Saved while waiting"))
    );
    load(&mut rig, &bus, 2, "Fresh after retry\n");
    rig.settle("same preview follows the ready editor", |desk| {
        desk.preview_source(preview) == Some(reopened)
            && desk
                .shown_preview()
                .is_some_and(|p| p.drawn() && !p.asking())
    });
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Fresh after retry"))
    );
}

#[test]
fn review_explicit_line_survives_pending_reattach_and_plain_open_preserves_it() {
    let text = (0..180).fold(String::new(), |mut text, n| {
        writeln!(text, "Paragraph {n:03}.\n").unwrap();
        text
    });
    let (mut rig, bus) = with_file("notes.md", &text);
    let original = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    rig.settle("preview starts at top", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && p.top_line() == Some(0))
    });
    assert!(
        !painted(&mut rig)
            .iter()
            .any(|s| s.contains("Paragraph 100"))
    );
    rig.desk().close_view(original);
    rig.nudge();
    assert!(rig.desk().views().get(original).is_none());
    rig.desk().open_file_as("notes.md", 201, true);
    assert_eq!(rig.desk().views().shown, Some(preview));
    rig.settle("linked reopen is held", |_| bus.file_calls().len() == 2);
    load(&mut rig, &bus, 1, &text);
    rig.settle("linked preview paints", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && !p.asking())
    });
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Paragraph 100"))
    );

    let reopened = rig.desk().preview_source(preview).unwrap();
    rig.desk().close_view(reopened);
    rig.nudge();
    assert!(rig.desk().views().get(reopened).is_none());
    rig.desk().open_file("notes.md", 0);
    rig.settle("plain reopen is held", |_| bus.file_calls().len() == 3);
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    load(&mut rig, &bus, 2, &text);
    rig.settle("plain preview paints", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && !p.asking())
    });
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));
}

#[test]
fn open_preview_creates_a_companion_that_follows_unsaved_text() {
    let (mut rig, bus) = with_file("notes.md", "A paragraph.\n");
    rig.resize(1440.0, 900.0);
    let source = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let companion = rig.desk().views().shown.unwrap();
    assert_ne!(source, companion);
    assert_eq!(rig.desk().preview_source(companion), Some(source));
    wait_for_draw(&mut rig, "the companion paints the file");
    assert!(
        painted(&mut rig)
            .iter()
            .any(|line| line.contains("A paragraph"))
    );
    move_preview_beside(&mut rig);
    assert_ne!(
        rig.desk().panes().placement(Resource::View(source)),
        rig.desk().panes().placement(Resource::View(companion)),
        "the companion moved beside the editor"
    );
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(source));
    // with a companion open, the probe-only selector is suppressed too.
    let geometry = rig.script.handler().geometry();
    let (page, body) = geometry
        .iter()
        .find_map(|page| {
            let body = ev_ui::Id::within(page.id(), ev_ui::Id::new("file-body"));
            Some((page.rect(), geometry.rect(body)?))
        })
        .expect("the editor's file page and body");
    assert!(
        (body.y - page.y).abs() < 0.5,
        "no toolbar above the editor: page y={}, body y={}",
        page.y,
        body.y
    );
    type_in_editor(&mut rig, "Unsaved: ");
    rig.nudge();
    rig.settle("the unfocused companion paints the unsaved edit", |desk| {
        let Body::File(tab) = &desk.views().get(source).unwrap().body else {
            return false;
        };
        let revision = tab.host.editor().document().buffer().revision();
        desk.views().shown == Some(source)
            && desk
                .views()
                .preview(companion)
                .is_some_and(|p| p.drawn() && p.shown() == Some(revision))
    });
    rig.desk().show_view(companion);
    rig.nudge();
    assert!(
        painted(&mut rig)
            .iter()
            .any(|line| line.contains("Unsaved:"))
    );
    assert_eq!(bus.file_calls().len(), 1, "no preview read or save");
    rig.desk().close_view(companion);
    assert!(rig.desk().shown_file_tab_mut().unwrap().dirty());
}

#[test]
#[allow(clippy::float_cmp)] // exact logical geometry from the presented chunks
fn inline_visuals_use_the_preview_pane_instead_of_the_prose_column() {
    use ev_desk::feed::paint::column;
    use ev_draw::{geom::Point, render::Drawn};

    const BODY: u64 = ev_ui::LINK | (14 << 32);
    let source = format!(
        "Prose stays in the reading column.\n\n{}\n\
         ```svg\n<svg xmlns='http://www.w3.org/2000/svg' width='2400' height='180'><rect width='2400' height='180'/></svg>\n```\n",
        common::preview_expand::wide_source()
    );
    let (mut rig, _) = with_file("notes.md", &source);
    rig.resize(1440.0, 900.0);
    rig.preview_shortcut();
    for split in [false, true] {
        if split {
            move_preview_beside(&mut rig);
        }
        rig.settle("prose, Mermaid and SVG have current chunks", |desk| {
            let Some(preview) = desk.shown_preview().filter(|p| p.drawn()) else {
                return false;
            };
            let surface = preview.view.surface();
            let width = surface.shown_viewport().w;
            surface
                .shown_rows()
                .filter(|row| {
                    row.prepared_width == Some(width)
                        && row
                            .chunk
                            .is_some_and(|chunk| row.index != 1 || chunk.hit_rect(BODY).is_some())
                })
                .count()
                == 3
        });
        assert!(rig.images.wait_idle(Duration::from_secs(20)));
        rig.nudge();

        let (clip, svg) = {
            let view = &rig.desk().shown_preview().unwrap().view;
            let surface = view.surface();
            let pane = view.presented_clip();
            assert_eq!(pane.w < 800.0, split, "actual preview pane: {pane:?}");
            let mut rows = surface.shown_rows();
            let prose = rows.next().unwrap().chunk.unwrap();
            let (left, _) = column(pane.w);
            assert_eq!(prose.texts()[0].origin.x, left);

            let mermaid = rows.next().unwrap();
            let body = mermaid.chunk.unwrap().hit_rect(BODY).unwrap();
            let body = body.translate(mermaid.rect.x, mermaid.rect.y);
            assert_eq!(body.x, pane.x + 20.0, "Mermaid left gutter");
            assert_eq!(body.w, pane.w - 40.0, "Mermaid body width");
            let edge = Point::new(body.x + 1.0, body.y + 5.0);
            assert_eq!(surface.hit(edge).and_then(|hit| hit.hit), Some(BODY));

            let svg = rows.next().unwrap().chunk.unwrap().images()[0];
            assert_eq!(svg.rect.x, 20.0, "SVG left gutter");
            assert_eq!(svg.rect.w, pane.w - 40.0, "SVG display width");
            (body.intersect(pane), svg)
        };
        let drawn = rig.script.handler().presenter().0.resolved_all();
        assert!(
            drawn.iter().any(
                |draw| matches!(draw, Drawn::Image(_, slot, _) if slot.clip == [clip.x, clip.y, clip.w, clip.h])
            ),
            "Mermaid tiles paint under the widened clip {clip:?}"
        );
        assert!(
            drawn.iter().any(
                |draw| matches!(draw, Drawn::Image(image, _, key) if *key == svg.key && image.rect == svg.rect)
            ),
            "SVG paints at its widened size"
        );
    }
}

fn move_preview_beside(rig: &mut Rig) {
    let at = rig.center_of("notes.md (preview)").expect("preview tab");
    let pane = rig.desk().panes().command();
    let id = ev_ui::Id::within(
        ev_ui::Id::new("pane").with(pane.serial()),
        ev_ui::Id::new("pane-root"),
    );
    let body = rig.script.handler().geometry().rect(id).unwrap();
    let drop = (body.x + body.w - 12.0, body.y + 200.0);
    for (kind, point) in [
        (PointerKind::Down, (at.x, at.y)),
        (PointerKind::Moved, drop),
        (PointerKind::Up, drop),
    ] {
        rig.send(Event::Pointer(
            Pointer::new(kind, point).with_button(ev_host::Button::Left),
        ));
        rig.pump();
    }
}

#[test]
fn closing_a_clean_editor_keeps_its_preview() {
    let (mut rig, bus) = with_file("notes.md", "# Saved heading\n");
    rig.resize(1440.0, 900.0);
    let editor = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "preview paints before closing");
    move_preview_beside(&mut rig);
    let pane = rig.desk().panes().placement(Resource::View(preview));
    assert_ne!(pane, rig.desk().panes().placement(Resource::View(editor)));
    let document = rig.desk().shown_preview().unwrap().document().clone();
    rig.desk().close_view(editor);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_none());
    assert!(
        rig.desk().views().get(preview).is_some(),
        "preview survives"
    );
    assert_eq!(rig.desk().panes().placement(Resource::View(preview)), pane);
    rig.desk().show_view(preview);
    rig.nudge();
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Saved heading"))
    );
    assert!(std::sync::Arc::ptr_eq(
        &document,
        rig.desk().shown_preview().unwrap().document()
    ));

    rig.desk().open_file("notes.md", 0);
    let reopened = rig.desk().views().shown.unwrap();
    assert_ne!(reopened, editor);
    rig.settle("reopened read", |_| bus.file_calls().len() == 2);
    load(&mut rig, &bus, 1, "Reopened text\n");
    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert_eq!(rig.desk().preview_source(preview), Some(reopened));
    assert_eq!(rig.desk().panes().placement(Resource::View(preview)), pane);
    rig.settle("reopened editor has a distinct revision", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && !std::sync::Arc::ptr_eq(&document, p.document()))
    });
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s.contains("Reopened text"))
    );
    rig.desk().close_view(preview);
    rig.nudge();
    assert!(rig.desk().views().get(preview).is_none());
    assert!(rig.desk().views().get(reopened).is_some());
}

#[test]
fn detached_preview_shortcut_reopens_at_its_top_line() {
    detached_preview_return(ReturnIntervention::None);
}

#[test]
fn detached_preview_shortcut_does_not_focus_after_another_selection() {
    detached_preview_return(ReturnIntervention::SelectSession);
}

#[test]
fn detached_preview_command_stays_stale_after_returning_to_the_preview() {
    detached_preview_return(ReturnIntervention::ReselectPreview);
}

#[test]
fn detached_preview_read_does_not_override_a_newer_editor_open() {
    detached_preview_return(ReturnIntervention::OpenEditor);
}

#[derive(Clone, Copy)]
enum ReturnIntervention {
    None,
    SelectSession,
    ReselectPreview,
    OpenEditor,
}

fn sectioned_text() -> String {
    let mut text = String::new();
    for n in 0..120 {
        writeln!(text, "## Section {n}\n\nParagraph {n}.\n").unwrap();
    }
    text
}

fn detached_preview_return(intervene: ReturnIntervention) {
    let text = sectioned_text();
    let (mut rig, bus) = with_file("notes.md", &text);
    rig.resize(1440.0, 900.0);
    let original = rig.desk().file_tabs().shown_tab().unwrap();
    let (editor, identity, session) = (
        original.serial,
        original.identity.clone(),
        original.session().clone(),
    );
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "preview draws");
    move_preview_beside(&mut rig);
    let pane = rig.desk().panes().placement(Resource::View(preview));
    let tabs = rig.desk().tabs();
    let other = tabs.get(tabs.active().unwrap()).unwrap().serial;
    let top = 200;
    rig.desk().shown_preview_mut().unwrap().show_line(top);
    rig.nudge();
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(top));
    rig.desk().close_view(editor);
    rig.desk().show_view(preview);
    rig.nudge();
    assert_eq!(rig.desk().preview_source(preview), None);
    if matches!(intervene, ReturnIntervention::ReselectPreview) {
        rig.desk().run(ev_desk::keys::Action::ToggleFilePreview);
        rig.nudge();
    } else {
        rig.preview_shortcut();
    }
    rig.settle("detached preview requests a source read", |_| {
        bus.file_calls().len() == 2
    });
    assert_eq!(bus.file_calls()[0], bus.file_calls()[1]);
    assert_eq!(rig.desk().views().shown, Some(preview), "read still held");
    let newer_line = 6;
    match intervene {
        ReturnIntervention::SelectSession | ReturnIntervention::ReselectPreview => {
            let at = rig.desk().tabs().find_serial(other).unwrap();
            rig.desk().activate_tab(at);
            rig.nudge();
            if matches!(intervene, ReturnIntervention::ReselectPreview) {
                rig.desk().show_view(preview);
                rig.nudge();
            }
        }
        ReturnIntervention::OpenEditor => {
            rig.desk().open_file("notes.md", newer_line);
            rig.nudge();
            assert_eq!(bus.file_calls().len(), 2, "reuse the held read");
        }
        ReturnIntervention::None => {}
    }
    load(&mut rig, &bus, 1, &text);
    assert_eq!(rig.desk().panes().placement(Resource::View(preview)), pane);
    let desk = rig.desk();
    let (reopened, tab) = desk
        .views()
        .iter()
        .find_map(|view| match &view.body {
            Body::File(tab) => Some((view.serial, tab)),
            _ => None,
        })
        .expect("reopened editor");
    assert_ne!(reopened, editor);
    assert_eq!(tab.identity, identity);
    assert_eq!(tab.session(), &session);
    let expected_line = if matches!(intervene, ReturnIntervention::OpenEditor) {
        newer_line - 1
    } else {
        top
    };
    let visible = tab.host.editor().visible_lines();
    assert_eq!(tab.host.editor().document().line(), expected_line as usize);
    assert_eq!(desk.preview_source(preview), Some(reopened));
    match intervene {
        ReturnIntervention::SelectSession => {
            assert_eq!(desk.views().shown, None, "session remains selected");
        }
        ReturnIntervention::ReselectPreview => assert_eq!(
            desk.views().shown,
            Some(preview),
            "preview remains selected"
        ),
        ReturnIntervention::OpenEditor => {
            assert_eq!(desk.views().shown, Some(reopened));
            assert_eq!(visible.start, 0, "no stale scroll");
            assert!(
                visible.contains(&(expected_line as usize)),
                "newer line {expected_line} not in {visible:?}"
            );
        }
        ReturnIntervention::None => {
            assert_eq!(desk.views().shown, Some(reopened));
            assert_eq!(visible.start, top as usize);
        }
    }
}

#[test]
fn detached_preview_return_waits_for_the_shared_editor_save() {
    detached_preview_return_during_shared_editor_save(false);
}

#[test]
fn a_new_open_on_the_saving_route_supersedes_the_detached_preview_return() {
    detached_preview_return_during_shared_editor_save(true);
}

fn detached_preview_return_during_shared_editor_save(supersede: bool) {
    use ev_live::SessionKey;

    let (mut rig, bus) = with_file("notes.md", "# Shared notes\n");
    let original = rig.desk().file_tabs().shown_tab().unwrap();
    let (editor, a) = (original.serial, original.session().clone());
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "preview draws");
    move_preview_beside(&mut rig);
    let pane = rig.desk().panes().placement(Resource::View(preview));

    let b = SessionKey::new(&a.machine, "second");
    rig.desk().open_session(&b);
    rig.settle("B's shared workspace is confirmed", |desk| {
        desk.feed().is_some_and(|feed| {
            let facts = &feed.snapshot().facts;
            feed.key() == &b && facts.native_file_root && facts.cwd.as_ref() == "/w"
        })
    });
    rig.desk().open_file("notes.md", 0);
    assert_eq!(rig.desk().views().shown, Some(editor));
    assert_eq!(rig.desk().file_tabs().shown_tab().unwrap().session(), &b);
    assert_eq!(rig.desk().preview_source(preview), None);
    rig.nudge();
    type_in_editor(&mut rig, "Draft: ");
    rig.key(Key::char('s'), Modifiers::META, code::S);
    rig.settle("B's save is held", |_| bus.file_calls().len() == 2);
    assert!(rig.desk().file_tabs().shown_tab().unwrap().host.saving());

    rig.desk().show_view(preview);
    rig.desk().run(ev_desk::keys::Action::ToggleFilePreview);
    rig.pump();
    assert_eq!(bus.file_calls().len(), 2, "no read ahead of B's save");
    assert_eq!(rig.desk().views().len(), 2, "one editor and one preview");
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert_eq!(rig.desk().preview_source(preview), None);
    assert_eq!(rig.desk().panes().placement(Resource::View(preview)), pane);

    if supersede {
        rig.desk().open_session(&b);
        rig.desk().open_file("notes.md", 0);
        assert_eq!(rig.desk().views().shown, Some(editor));
        let tab = rig.desk().file_tabs().shown_tab().unwrap();
        assert_eq!(tab.session(), &b);
        assert!(tab.host.saving());
    }
    bus.answer_save(1, Ok("v2"));
    if supersede {
        rig.settle("B's save is acknowledged", |desk| {
            desk.file_tabs()
                .shown_tab()
                .is_some_and(|tab| !tab.host.saving() && !tab.dirty())
        });
        assert_eq!(rig.desk().preview_source(preview), None, "A stays detached");
    } else {
        rig.settle("A's preview reattaches to the admitted editor", |desk| {
            desk.preview_source(preview) == Some(editor)
        });
    }
    assert_eq!(rig.desk().views().shown, Some(editor));
    let expected_session = if supersede { &b } else { &a };
    assert_eq!(
        rig.desk().file_tabs().shown_tab().unwrap().session(),
        expected_session
    );
    assert_eq!(rig.desk().views().len(), 2);
    assert_eq!(rig.desk().panes().placement(Resource::View(preview)), pane);
    assert_eq!(bus.file_calls().len(), 2, "keep the acknowledged buffer");
}

fn dirty_companion() -> (Rig, Bus, u64, u64) {
    let (mut rig, bus) = with_file("notes.md", "Saved revision\n");
    let editor = rig.desk().views().shown.unwrap();
    type_in_editor(&mut rig, "FirstDraft ");
    rig.nudge();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "the companion paints the draft");
    assert!(painted(&mut rig).iter().any(|s| s.contains("FirstDraft")));
    (rig, bus, editor, preview)
}

#[test]
fn cancel_keeps_the_draft_and_save_and_close_keeps_the_acknowledged_edit() {
    let (mut rig, bus, editor, preview) = dirty_companion();
    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Cancel");
    assert!(rig.desk().shown_file_tab_mut().unwrap().dirty());
    assert_eq!(rig.desk().preview_source(preview), Some(editor));
    rig.desk().show_view(preview);
    rig.nudge();
    assert!(painted(&mut rig).iter().any(|s| s.contains("FirstDraft")));
    let installed = rig.desk().shown_preview().unwrap().document().clone();

    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Save");
    rig.settle("save sent", |_| bus.file_calls().len() == 2);
    assert_eq!(
        bus.file_calls()[1].1.as_ref().unwrap().0,
        "FirstDraft Saved revision\n"
    );
    bus.answer_save(1, Ok("v2"));
    rig.settle("editor closes after acknowledgment", |desk| {
        desk.views().get(editor).is_none()
    });
    rig.desk().show_view(preview);
    rig.nudge();
    assert!(painted(&mut rig).iter().any(|s| s.contains("FirstDraft")));
    assert!(std::sync::Arc::ptr_eq(
        &installed,
        rig.desk().shown_preview().unwrap().document()
    ));
}

#[test]
fn discard_suppresses_installed_draft_and_rejects_late_draft_worker() {
    let (mut rig, bus, editor, preview) = dirty_companion();
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    rig.desk().show_file(editor);
    rig.nudge();
    type_in_editor(&mut rig, "LateDraft ");
    rig.nudge();
    rig.desk().show_view(preview);
    rig.nudge();
    let old_ticket = rig
        .desk()
        .shown_preview()
        .unwrap()
        .preparation()
        .expect("late draft ticket");

    // Leave the last painted rows waiting on the manual prepare pool.
    rig.desk()
        .shown_preview_mut()
        .unwrap()
        .view
        .set_budget(Duration::ZERO, Duration::ZERO);
    rig.send(Event::Resized {
        size: (common::WIDTH + 137.0, common::HEIGHT),
        scale: 2.0,
    });
    assert!(rig.script.frame(rig.window));
    assert!(
        rig.desk()
            .shown_preview()
            .unwrap()
            .view
            .layout()
            .unwrap()
            .needs_frame
    );

    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(editor).is_none());
    rig.desk().show_view(preview);
    rig.nudge();
    let p = rig.desk().shown_preview().unwrap();
    assert_eq!(p.shown(), None, "installed draft suppressed immediately");
    assert!(p.words().is_some());
    assert_eq!(
        p.preparation(),
        Some(old_ticket),
        "the held worker still owns the slot"
    );
    assert!(
        p.view.layout().unwrap().needs_frame,
        "the old layout still waits"
    );
    assert!(
        !ev_ui::App::wake(rig.desk()),
        "status page must not poll old rows"
    );

    let before = gate.posted();
    let consumed = rig.desk().md_previews_consumed();
    gate.pass(1);
    gate.wait_posted(before);
    rig.settle("old worker rejected and saved build starts", |desk| {
        desk.md_previews_consumed() > consumed
            && desk.shown_preview().is_some_and(|p| {
                p.preparation()
                    .is_some_and(|next| next.ticket != old_ticket.ticket)
            })
    });
    assert_eq!(rig.desk().shown_preview().unwrap().shown(), None);
    gate.hold(false);
    rig.settle("saved text paints", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown().is_some() && p.drawn())
    });
    let text = painted(&mut rig).join(" ");
    assert!(text.contains("Saved revision"), "{text}");
    assert!(!text.contains("Draft"), "{text}");
    assert_eq!(bus.file_calls().len(), 1, "no reread or save on discard");
}

#[test]
fn discard_uses_the_acknowledged_save_even_if_newer_typing_kept_the_editor_open() {
    let (mut rig, bus, editor, preview) = dirty_companion();
    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Save");
    rig.settle("save sent", |_| bus.file_calls().len() == 2);
    type_in_editor(&mut rig, "NewerDraft ");
    let consumed = rig.desk().documents_consumed();
    bus.answer_save(1, Ok("v2"));
    rig.settle("save answered", |desk| desk.documents_consumed() > consumed);
    assert!(rig.desk().shown_file_tab_mut().unwrap().dirty());
    assert_eq!(rig.desk().preview_source(preview), Some(editor));

    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(editor).is_none());
    rig.desk().show_view(preview);
    rig.settle("acknowledged text paints", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown().is_some() && p.drawn())
    });
    let text = painted(&mut rig).join(" ");
    assert!(text.contains("FirstDraft Saved revision"), "{text}");
    assert!(!text.contains("NewerDraft"), "{text}");
    assert_eq!(bus.file_calls().len(), 2);
}

/// Waits until the preview on screen shows the editor's text as it is
/// now, its rows in view prepared.
pub fn shown(rig: &mut Rig) {
    rig.settle("the preview shows the editor's text", |desk| {
        let Some(tab) = desk.file_tabs().shown_tab() else {
            return false;
        };
        let revision = tab.host.editor().document().buffer().revision();
        desk.shown_preview()
            .is_some_and(|p| p.shown() == Some(revision) && !p.asking() && p.drawn())
    });
    rig.pump();
}

/// The texts the preview painted in its rows in view, top to bottom.
pub fn painted(rig: &mut Rig) -> Vec<String> {
    preview_text(rig.desk().shown_preview().expect("a preview"))
}

pub fn preview_text(preview: &MdPreview) -> Vec<String> {
    let surface = preview.view.surface();
    let mut out: Vec<(f32, f32, String)> = surface
        .shown_rows()
        .filter_map(|row| row.chunk.map(|chunk| (row.rect, chunk)))
        .flat_map(|(rect, chunk)| {
            chunk.texts().iter().map(move |text| {
                let words = text
                    .shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect::<String>();
                (rect.y + text.origin.y, rect.x + text.origin.x, words)
            })
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    out.into_iter().map(|t| t.2).collect()
}

/// Types `text` in INSERT mode at the editor's cursor, as the keys would,
/// whether or not the editor is on screen.
pub(super) fn type_in_editor(rig: &mut Rig, text: &str) {
    let tab = rig.desk().shown_file_tab_mut().expect("a file tab");
    let doc = tab.host.editor_mut().document_mut();
    let cx = ev_edit::doc::Cx::default();
    let key = KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i");
    doc.key(&key, &cx);
    doc.text_event(&TextEvent::Commit(text.into()), &cx);
    let esc = KeyEvent::new(KeyState::Down, Key::Escape);
    doc.key(&esc, &cx);
}

fn replace_source(rig: &mut Rig, text: String) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .document_mut();
    let len = doc.buffer().len();
    doc.text_event_in(
        &TextEvent::CommitReplacing {
            text,
            range: (0, len),
        },
        Some(0..len),
        &ev_edit::doc::Cx::default(),
    );
    rig.nudge();
    shown(rig);
}

#[test]
fn drag_selects_rendered_markdown_in_split_mode() {
    let (mut rig, _) = with_file(
        "README.md",
        "# Top heading\n\nSome **bold** and `literal` text.\n",
    );
    rig.resize(1400.0, 800.0);
    rig.click_label("Split");
    shown(&mut rig);
    let (start, end) = {
        let preview = rig.desk().shown_preview().expect("preview");
        let mut rows = preview.view.surface().shown_rows();
        (
            common::text_point(&rows.next().unwrap(), 4),
            common::text_point(&rows.next().unwrap(), 21),
        )
    };
    rig.drag_text(start, end);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("heading\nSome bold and literal"),
    );
}

#[test]
fn a_held_preview_drag_scrolls_and_copies_beyond_the_viewport() {
    let mut source = String::new();
    for n in 0..60 {
        writeln!(source, "Paragraph {n:02}.\n").unwrap();
    }
    let (mut rig, _) = with_file("README.md", &source);
    rig.resize(1400.0, common::HEIGHT);
    rig.click_label("Split");
    shown(&mut rig);
    let (start, last_visible) = {
        let preview = rig.desk().shown_preview().unwrap();
        let surface = preview.view.surface();
        let mut rows = surface.shown_rows();
        let start = common::text_point(&rows.next().unwrap(), 0);
        (start, rows.last().unwrap().index)
    };
    let below = (1420.0, common::HEIGHT + 85.0);
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Down,
        (start.x, start.y),
    )));
    rig.pump();
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, below)));
    for _ in 0..16 {
        assert!(
            rig.script.frame(rig.window),
            "the held drag keeps scrolling"
        );
        rig.pool.run_pending(usize::MAX);
    }
    rig.send(Event::Pointer(Pointer::new(PointerKind::Up, below)));
    rig.pump();
    assert!(
        !rig.script.frame(rig.window),
        "release ends the refresh loop"
    );
    rig.cmd('c', code::C);
    let copied = rig.script.host().clipboard.as_deref().unwrap();
    assert!(
        copied.starts_with("Paragraph 00.\nParagraph 01."),
        "{copied}"
    );
    assert!(
        copied.lines().count() > last_visible + 1,
        "the selection should include newly visible rows: {copied}"
    );

    let (start, before) = {
        let preview = rig.desk().shown_preview().unwrap();
        let row = preview.view.surface().shown_rows().nth(2).unwrap();
        (
            common::text_point(&row, 4),
            preview.view.layout().unwrap().scroll,
        )
    };
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Down,
        (start.x, start.y),
    )));
    rig.pump();
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (start.x, -40.0),
    )));
    for _ in 0..5 {
        assert!(rig.script.frame(rig.window));
        rig.pool.run_pending(usize::MAX);
    }
    let scroll = |rig: &mut Rig| {
        rig.desk()
            .shown_preview()
            .unwrap()
            .view
            .layout()
            .unwrap()
            .scroll
    };
    assert!(scroll(&mut rig) < before, "the upper edge scrolls back");
    let before_loss = scroll(&mut rig);
    rig.send(Event::Focus(false));
    rig.pump();
    assert!(scroll(&mut rig) >= before_loss, "focus loss stops the drag");
    assert!(!rig.script.frame(rig.window));
}

#[test]
fn an_edge_drag_can_extend_over_an_append_but_rejects_an_interior_edit() {
    let original = (0..40).fold(String::new(), |mut text, n| {
        writeln!(text, "Paragraph {n:02}.\n").unwrap();
        text
    });
    for edit in [false, true] {
        let (mut rig, _) = with_file("README.md", &original);
        toggle(&mut rig);
        shown(&mut rig);
        let (start, last_visible) = {
            let preview = rig.desk().shown_preview().unwrap();
            let mut rows = preview.view.surface().shown_rows();
            let start = common::text_point(&rows.next().unwrap(), 0);
            (start, rows.last().unwrap().index)
        };
        let below = (start.x + 250.0, common::HEIGHT + 85.0);
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Down,
            (start.x, start.y),
        )));
        rig.pump();
        rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, below)));
        assert!(rig.script.frame(rig.window));
        replace_source(
            &mut rig,
            if edit {
                original.replace("Paragraph 01.", "Edited content.")
            } else {
                format!("{original}Appended text.\n")
            },
        );
        rig.send(Event::Pointer(Pointer::new(PointerKind::Up, below)));
        rig.pump();
        rig.script.host_mut().clipboard = Some("sentinel".into());
        rig.cmd('c', code::C);
        let copied = rig.script.host().clipboard.as_deref().unwrap();
        if edit {
            assert_eq!(copied, "sentinel");
        } else {
            assert!(copied.starts_with("Paragraph 00.\nParagraph 01."));
            assert!(copied.lines().count() > last_visible + 1);
        }
    }
}

#[test]
fn markdown_preview_copies_a_whole_code_block() {
    let code = format!("\tlet café = 1;  \n{}", "next line\n".repeat(43));
    let source = format!("```text\n{code}\n```\n\n```text\nsecond\n```\n");
    let (mut rig, _) = with_file("README.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    rig.click_label("Copy code");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(code.as_str()));
}

#[test]
fn selection_does_not_copy_a_replaced_interior_row() {
    let original = "First endpoint.\n\nOriginal middle.\n\nLast endpoint.\n";
    let (mut rig, _) = with_file("README.md", original);
    toggle(&mut rig);
    shown(&mut rig);
    let (start, end) = {
        let preview = rig.desk().shown_preview().unwrap();
        let mut rows = preview.view.surface().shown_rows();
        (
            common::text_point(&rows.next().unwrap(), 0),
            common::text_point(&rows.nth(1).unwrap(), 4),
        )
    };
    rig.drag_text(start, end);
    rig.cmd('c', code::C);
    let selected = "First endpoint.\nOriginal middle.\nLast";
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(selected));
    for (text, expected) in [
        (
            format!("{original}\nAppended beyond the selection.\n"),
            selected,
        ),
        (
            original.replace("Original middle", "Replacement middle"),
            "sentinel",
        ),
    ] {
        replace_source(&mut rig, text);
        rig.script.host_mut().clipboard = Some("sentinel".to_owned());
        rig.cmd('c', code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
    }
}

#[test]
fn toggle_file_preview_renders_the_editors_text_with_the_feeds_rows() {
    let (mut rig, _bus) = with_file("README.md", "# Title\n\nHello *world*.\n\n- one\n- two\n");
    assert!(rig.desk().shown_preview().is_none(), "the editor first");
    toggle(&mut rig);
    shown(&mut rig);
    // the feed's rows: a heading, a paragraph, two list items
    let preview = rig.desk().shown_preview().expect("a preview");
    let kinds: Vec<String> = (0..preview.list().len())
        .filter_map(|at| preview.list().get(at))
        .map(|row| match row {
            PreviewRow::Feed(row, _) => match row.body() {
                RowBody::Text(block) => match block.kind {
                    BlockKind::Heading(n) => format!("h{n}"),
                    BlockKind::Paragraph => "p".into(),
                    BlockKind::ListItem { .. } => "li".into(),
                    _ => "other".into(),
                },
                _ => "not text".into(),
            },
            _ => "own".into(),
        })
        .collect();
    assert_eq!(kinds, ["h1", "p", "li", "li"]);
    let texts = painted(&mut rig);
    assert!(texts.iter().any(|t| t == "Title"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Hello world."), "{texts:?}");
    // Cmd-Shift-V again: the editor, with its text untouched
    toggle(&mut rig);
    rig.pump();
    assert!(rig.desk().shown_preview().is_none());
    let tab = rig.desk().file_tabs().shown_tab().expect("a file tab");
    assert!(!tab.dirty(), "a preview changes nothing");
}

#[test]
fn fenced_code_uses_the_editor_syntax_palette() {
    use ev_desk::theme::{role, slots::CODE_TEXT};
    use ev_draw::color::Paint;
    use ev_edit::{highlight::Role, palette::role_slot};

    let source = "```rust\nfn example() -> u32 { 42 }\n```\n\n\
                  ```other\nfn example() -> u32 { 42 }\n```\n";
    let (mut rig, _) = with_file("example.md", source);
    toggle(&mut rig);
    shown(&mut rig);

    let preview = rig.desk().shown_preview().unwrap();
    let leading_ink: Vec<_> = preview
        .view
        .surface()
        .shown_rows()
        .map(|row| {
            let shaped = &row.chunk.unwrap().texts()[0].shaped;
            let glyph = shaped.glyphs().first().unwrap();
            assert_eq!(glyph.glyph, u32::from('f'));
            shaped.style(glyph.run).paint
        })
        .collect();
    assert_eq!(
        leading_ink,
        [
            Paint::indexed(role_slot(Role::Keyword)),
            Paint::indexed(CODE_TEXT)
        ]
    );

    let query = "fn example";
    rig.cmd('f', code::F);
    rig.type_text(query);
    rig.settle("both fenced-code matches are painted", |desk| {
        desk.shown_preview_mut()
            .and_then(|preview| preview.search())
            .is_some_and(|search| {
                !search.scanning() && !search.is_stale() && search.set().len() == 2
            })
    });
    rig.pump();

    let preview = rig.desk().shown_preview().unwrap();
    let mut rows = preview.view.surface().shown_rows();
    for (fill, ink) in [
        (role::FIND_CURRENT, role::FIND_CURRENT_TEXT),
        (role::FIND, CODE_TEXT),
    ] {
        let row = rows.next().expect("both fences are visible");
        let shaped = &row.chunk.unwrap().texts()[0].shaped;
        for glyph in shaped.glyphs() {
            let style = shaped.style(glyph.run);
            if (glyph.cluster as usize) < query.len() {
                assert_eq!(style.background, Some(Paint::indexed(fill)));
                assert_eq!(style.paint, Paint::indexed(ink));
            } else {
                assert_eq!(style.background, None);
            }
        }
    }
    assert!(rows.next().is_none());
}

fn fence_ink(rig: &mut Rig, id: u64) -> ev_draw::color::Paint {
    let preview = rig.desk().shown_preview().unwrap();
    let row = preview
        .view
        .surface()
        .shown_rows()
        .find(|row| row.id == id)
        .expect("the unchanged fence row stays visible");
    let shaped = &row.chunk.unwrap().texts()[0].shaped;
    shaped.style(shaped.glyphs()[0].run).paint
}

fn undo_editor_edit(rig: &mut Rig) {
    let editor = rig.desk().shown_file_tab_mut().unwrap().host.editor_mut();
    let undo = KeyEvent::new(KeyState::Down, Key::char('u')).with_text("u");
    editor
        .document_mut()
        .key(&undo, &ev_edit::doc::Cx::default());
    rig.nudge();
    shown(rig);
}

#[test]
fn retained_code_repaints_when_syntax_admission_changes() {
    use ev_desk::theme::slots::CODE_TEXT;
    use ev_draw::color::Paint;
    use ev_edit::{highlight::Role, palette::role_slot};

    let code = format!(
        "fn example() {{}}\n{}// continuation",
        "// more\n".repeat(39)
    );
    let source = format!("Lead.\n\n```rust\n{code}\n```\n");
    let block = |len| format!("```rust\n// {}\n```\n\n", "x".repeat(len - 3));
    // Leave just enough room for the two chunks without their separator.
    let prefix = block(16 * 1024).repeat(7) + &block(16 * 1024 - code.len() + 1);
    let syntax = Paint::indexed(role_slot(Role::Keyword));
    let (mut rig, _) = with_file("example.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    let target = rig
        .desk()
        .shown_preview()
        .unwrap()
        .document()
        .rows
        .get(1)
        .unwrap()
        .id
        .0;
    assert_eq!(fence_ink(&mut rig, target), syntax);

    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .document_mut()
        .goto_line(1);
    type_in_editor(&mut rig, &prefix);
    rig.nudge();
    shown(&mut rig);
    assert_eq!(fence_ink(&mut rig, target), Paint::indexed(CODE_TEXT));

    undo_editor_edit(&mut rig);
    assert_eq!(fence_ink(&mut rig, target), syntax);
}

#[test]
fn a_fence_edit_recolors_its_unchanged_continuation() {
    use ev_draw::color::Paint;
    use ev_edit::{highlight::Role, palette::role_slot};

    let source = format!(
        "# Rust across the preview boundary\n\n```rust\n/*\n{}\
         comment before the boundary é\nfn commented() -> u32 {{ 42 }}\n// */\n\
         fn live() -> u32 {{ 7 }}\n// Still code\n// End of example\n```\n",
        "// comment\n".repeat(38)
    );
    let (mut rig, _) = with_file("example.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    let preview = rig.desk().shown_preview_mut().unwrap();
    let target = preview
        .document()
        .rows
        .iter()
        .find(|row| {
            matches!(&*row.body, RowBody::Text(block)
                if matches!(block.kind, BlockKind::Code { first_line: 41, .. }))
        })
        .unwrap()
        .id
        .0;
    preview.show_line(43);
    rig.nudge();
    shown(&mut rig);
    let comment = Paint::indexed(role_slot(Role::Comment));
    let keyword = Paint::indexed(role_slot(Role::Keyword));
    assert_eq!(fence_ink(&mut rig, target), comment);

    // Turn the block opener into a line comment without touching the
    // continuation row. The close on line 42 is already a line comment.
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .document_mut()
        .goto_line(4);
    type_in_editor(&mut rig, "//");
    rig.nudge();
    shown(&mut rig);
    assert_eq!(fence_ink(&mut rig, target), keyword);

    undo_editor_edit(&mut rig);
    assert_eq!(fence_ink(&mut rig, target), comment);
}

#[test]
fn the_preview_shows_unsaved_edits_and_follows_edits_made_while_it_shows() {
    let (mut rig, _bus) = with_file("notes.md", "first\n");
    type_in_editor(&mut rig, "unsaved line\n\n");
    toggle(&mut rig);
    shown(&mut rig);
    let texts = painted(&mut rig);
    assert!(texts.iter().any(|t| t == "unsaved line"), "{texts:?}");
    assert!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .is_some_and(ev_desk::file_tabs::FileTab::dirty),
        "the edit is not saved"
    );
    // an edit while the preview shows: it derives again
    type_in_editor(&mut rig, "another\n\n");
    rig.nudge();
    shown(&mut rig);
    let texts = painted(&mut rig);
    assert!(texts.iter().any(|t| t == "another"), "{texts:?}");
}

#[test]
fn split_shows_an_unsaved_paragraph_inserted_at_the_top() {
    let text = format!("# Existing heading\n\n{}", "Body paragraph.\n\n".repeat(80));
    let (mut rig, _bus) = with_file("long.md", &text);
    rig.resize(1400.0, 800.0);
    rig.click_label("Split");
    shown(&mut rig);

    let preview = rig.desk().shown_preview().expect("a preview");
    let heading = preview.document().ids[0];
    let layout = preview.view.layout().expect("a painted preview");
    assert!(layout.content_height > preview.view.surface().shown_viewport().h);
    assert_eq!(layout.scroll, 0.0);

    rig.type_text("Unsaved first paragraph.\n\n");
    shown(&mut rig);

    let texts = painted(&mut rig);
    assert_eq!(
        texts.first().map(String::as_str),
        Some("Unsaved first paragraph.")
    );
    let preview = rig.desk().shown_preview().expect("a preview");
    assert_eq!(preview.document().ids.get(1), Some(&heading));
    assert_eq!(preview.view.layout().unwrap().scroll, 0.0);
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
}

#[test]
fn split_previews_real_unsaved_edits_and_routes_find_by_surface() {
    let (mut rig, bus) = with_file("notes.md", "Original paragraph.\n\nSearch target.\n");
    rig.resize(1400.0, 800.0);
    rig.click_label("Split");
    shown(&mut rig);
    let wide = rig
        .desk()
        .shown_preview()
        .unwrap()
        .view
        .surface()
        .shown_viewport();
    assert_eq!(
        rig.desk().file_tabs().shown_tab().unwrap().mode,
        FileMode::Split
    );

    rig.type_text("Unsaved paragraph.\n\n");
    shown(&mut rig);
    assert!(
        painted(&mut rig)
            .iter()
            .any(|line| line == "Unsaved paragraph.")
    );
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
    assert_eq!(bus.file_calls().len(), 1, "only the initial file read");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.key(Key::char('u'), Modifiers::NONE, code::U);
    shown(&mut rig);
    assert_eq!(painted(&mut rig), ["Original paragraph.", "Search target."]);

    // The focused editor uses Find, including when its Find field has the keyboard.
    rig.cmd('f', code::F);
    rig.cmd('f', code::F);
    rig.type_text("Original");
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .document()
            .find()
            .query(),
        "Original"
    );
    assert!(rig.desk().shown_preview_mut().unwrap().search().is_none());

    rig.click(wide.x + wide.w / 2.0, wide.y + wide.h / 2.0);
    rig.cmd('f', code::F);
    rig.type_text("Search");
    // Cmd-F also routes through the preview's floating Find field and selects its query.
    rig.cmd('f', code::F);
    rig.type_text("target");
    let preview = rig.desk().shown_preview_mut().unwrap();
    assert_eq!(preview.search().unwrap().query(), "target");
    let document = std::sync::Arc::clone(preview.document());

    rig.click_label("Preview");
    shown(&mut rig);
    let preview = rig.desk().shown_preview_mut().unwrap();
    assert!(std::sync::Arc::ptr_eq(&document, preview.document()));
    assert_eq!(preview.search().unwrap().query(), "target");
    rig.click_label("Split");
    rig.resize(760.0, 700.0);
    shown(&mut rig);
    let narrow = rig
        .desk()
        .shown_preview()
        .unwrap()
        .view
        .surface()
        .shown_viewport();
    assert!(
        narrow.x < wide.x && narrow.y > wide.y,
        "the narrow split stacks the surfaces"
    );
}

#[test]
fn split_preview_advances_while_each_build_is_overtaken_by_typing() {
    let (mut rig, bus) = with_file("notes.md", "old words\n");
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    rig.click_label("Split");

    let preparation = |rig: &mut Rig| rig.desk().shown_preview().unwrap().preparation().unwrap();
    let mut prefix = String::new();
    for part in ["one ", "two ", "three ", "four "] {
        let asked = preparation(&mut rig);
        rig.type_text(part);
        let latest = rig
            .desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .document()
            .buffer()
            .revision();
        assert!(latest > asked.revision);
        assert_eq!(preparation(&mut rig), asked, "one build stays in flight");

        let before = gate.posted();
        gate.pass(1);
        gate.wait_posted(before);
        rig.pump();
        assert_eq!(
            rig.desk().shown_preview().unwrap().shown(),
            Some(asked.revision)
        );
        assert_eq!(painted(&mut rig), [format!("{prefix}old words")]);
        let next = preparation(&mut rig);
        assert_eq!(
            next.revision, latest,
            "the next build samples the newest buffer"
        );
        assert!(next.ticket > asked.ticket);
        prefix.push_str(part);
    }

    gate.hold(false);
    shown(&mut rig);
    assert_eq!(painted(&mut rig), [format!("{prefix}old words")]);
    assert_eq!(bus.file_calls().len(), 1, "only the original read");
}

#[test]
fn edit_and_preview_in_the_header_switch_and_only_markdown_has_them() {
    let (mut rig, _bus) = with_file("guide.markdown", "# Guide\n");
    assert!(
        common::views::tree_node(&rig, "Edit").is_some(),
        "Edit in the header"
    );
    let at = common::views::tree_node(&rig, "Preview").expect("Preview in the header");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    shown(&mut rig);
    let at = common::views::tree_node(&rig, "Edit").expect("Edit in the header");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.pump();
    assert!(rig.desk().shown_preview().is_none(), "the editor again");
    // a text file has no header and Cmd-Shift-V does nothing
    let (mut rig, _bus) = with_file("notes.txt", "plain\n");
    assert!(common::views::tree_node(&rig, "Preview").is_none());
    toggle(&mut rig);
    rig.pump();
    assert!(rig.desk().shown_preview().is_none());
    assert_eq!(rig.desk().notice(), None);
}

#[test]
fn front_matter_is_a_block_of_fields_before_the_text() {
    let (mut rig, _bus) = with_file(
        "plan.md",
        "---\ntitle: Release plan\nowner: ops\n---\n# Steps\n",
    );
    toggle(&mut rig);
    shown(&mut rig);
    let texts = painted(&mut rig);
    assert_eq!(
        texts,
        ["title", "Release plan", "owner", "ops", "Steps"],
        "keys and values, then the heading"
    );
}

#[test]
fn companion_shortcut_hands_off_the_editors_new_position_each_time() {
    let (mut rig, _) = with_file("long.md", &sectioned_text());
    let editor = rig.desk().views().shown.unwrap();
    let scroll = |rig: &mut Rig, line| {
        rig.desk()
            .shown_file_tab_mut()
            .expect("editor")
            .host
            .editor_mut()
            .scroll_to_line(line);
        rig.nudge();
        assert_eq!(
            rig.desk()
                .file_tabs()
                .shown_tab()
                .unwrap()
                .host
                .editor()
                .visible_lines()
                .start,
            line
        );
    };
    scroll(&mut rig, 200);
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    assert_eq!(rig.desk().preview_source(preview), Some(editor));
    wait_for_draw(&mut rig, "the first preview draws");
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));

    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(editor));
    scroll(&mut rig, 360);

    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    rig.nudge();
    assert_eq!(
        rig.desk().shown_preview().unwrap().top_line(),
        Some(360),
        "the existing companion must take the editor's new position"
    );
    assert!(
        painted(&mut rig)
            .first()
            .is_some_and(|text| text == "Section 90")
    );
    rig.preview_shortcut();
    rig.nudge();
    assert_eq!(rig.desk().views().shown, Some(editor));
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .visible_lines()
            .start,
        360
    );
}

#[test]
fn companion_shortcut_preserves_the_preview_offset_when_the_editor_has_not_moved() {
    use ev_ui::surface::Anchor;

    let (mut rig, _) = with_file("long.md", &sectioned_text());
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "the preview draws");
    rig.desk().shown_preview_mut().unwrap().show_line(200);
    rig.nudge();
    rig.desk().shown_preview_mut().unwrap().scroll_by(3.0);
    rig.nudge();
    let shown = rig.desk().shown_preview().unwrap();
    assert_eq!(shown.top_line(), Some(200));
    let anchor = shown.view.surface().anchor();
    assert!(matches!(anchor, Anchor::Row { offset, .. } if offset != 0.0));

    rig.preview_shortcut();
    rig.nudge();
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .visible_lines()
            .start,
        200
    );
    rig.preview_shortcut();
    rig.nudge();
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert_eq!(
        rig.desk().shown_preview().unwrap().view.surface().anchor(),
        anchor
    );
}

#[test]
fn companion_shortcut_waits_for_the_requested_revision_and_returns_before_it_arrives() {
    use common::editor::replace_file_text;

    let original = sectioned_text();
    let (mut rig, _) = with_file("notes.md", &original);
    rig.resize(1440.0, 900.0);
    let editor = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "preview draws");
    move_preview_beside(&mut rig);
    rig.desk().show_view(editor);
    rig.nudge();

    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    let older = format!("{original}\nA new ending.\n");
    replace_file_text(&mut rig, older.clone()).goto_line(0);
    rig.nudge();
    let older_revision = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .document()
        .buffer()
        .revision();
    rig.settle("older preview job is held", |desk| {
        desk.views()
            .preview(preview)
            .unwrap()
            .preparation()
            .is_some_and(|job| job.revision == older_revision)
    });
    let latest = format!("# Inserted\n\nNew paragraph.\n\n{older}");
    replace_file_text(&mut rig, latest).goto_line(0);
    rig.nudge();
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .scroll_to_line(360);
    rig.nudge();
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .visible_lines()
            .start,
        360,
        "the editor actually reached the requested line"
    );
    let latest_revision = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .document()
        .buffer()
        .revision();

    rig.preview_shortcut();
    assert_eq!(rig.desk().views().shown, Some(preview));
    rig.preview_shortcut();
    rig.nudge();
    assert_eq!(rig.desk().views().shown, Some(editor));
    let retained = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .visible_lines()
        .start;
    // Re-enter before either pending document has been adopted.
    rig.preview_shortcut();
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    rig.settle("older preview adopted", |desk| {
        desk.views().preview(preview).unwrap().shown() == Some(older_revision)
    });
    gate.hold(false);
    rig.settle("requested revision adopted", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && p.shown() == Some(latest_revision))
    });
    assert_eq!(retained, 360, "switching back while work is pending");
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(360));
    assert!(
        painted(&mut rig)
            .first()
            .is_some_and(|text| text == "Section 89")
    );
}

#[test]
fn companion_does_not_replay_a_pending_handoff_from_a_discarded_draft() {
    use common::editor::replace_file_text;

    let original = sectioned_text();
    let (mut rig, bus) = with_file("notes.md", &original);
    rig.resize(1440.0, 900.0);
    let editor = rig.desk().views().shown.unwrap();
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .scroll_to_line(200);
    rig.nudge();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    wait_for_draw(&mut rig, "saved preview draws");
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));

    move_preview_beside(&mut rig);
    rig.desk().show_view(editor);
    rig.nudge();
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    replace_file_text(&mut rig, format!("# Draft\n\n{original}")).goto_line(0);
    rig.nudge();
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .scroll_to_line(360);
    rig.nudge();
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .visible_lines()
            .start,
        360
    );
    rig.preview_shortcut();
    rig.settle("the draft preview build is held", |desk| {
        desk.views().preview(preview).unwrap().asking()
    });
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));
    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(editor).is_none());
    rig.desk().show_view(preview);
    rig.nudge();
    gate.hold(false);
    rig.settle(
        "saved preview is idle after discarding the held job",
        |desk| {
            desk.shown_preview()
                .is_some_and(|p| p.drawn() && !p.asking() && p.words().is_none())
        },
    );
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));

    // Reopen from the saved companion, then select its tab directly.
    // Another editor shortcut would replace the pending navigation and
    // conceal a line left over from the draft.
    rig.preview_shortcut();
    rig.settle("the editor reopens", |_| bus.file_calls().len() == 2);
    load(&mut rig, &bus, 1, &original);
    let reopened = rig.desk().views().shown.unwrap();
    assert_eq!(rig.desk().preview_source(preview), Some(reopened));
    assert_ne!(reopened, editor);
    rig.desk().show_view(preview);
    rig.nudge();
    rig.settle("the reopened editor preview is current", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && !p.asking() && p.words().is_none())
    });
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(200));
}

#[test]
fn switching_keeps_the_reader_near_the_same_line() {
    let text = sectioned_text();
    let (mut rig, _bus) = with_file("long.md", &text);
    // the editor at line 200: section 50's heading
    rig.desk()
        .shown_file_tab_mut()
        .expect("tab")
        .host
        .editor_mut()
        .scroll_to_line(200);
    // a change made outside a frame needs a frame to be seen
    rig.nudge();
    toggle(&mut rig);
    shown(&mut rig);
    let top = rig.desk().shown_preview().and_then(MdPreview::top_line);
    assert_eq!(top, Some(200), "the heading on line 200 at the top");
    assert!(painted(&mut rig).first().is_some_and(|t| t == "Section 50"));
    // the preview scrolled on: the editor opens at the line on top
    rig.desk()
        .shown_preview_mut()
        .expect("preview")
        .scroll_by(400.0);
    rig.nudge();
    let top = rig
        .desk()
        .shown_preview()
        .and_then(MdPreview::top_line)
        .expect("a line on top");
    assert!(top > 200, "scrolled down to {top}");
    toggle(&mut rig);
    rig.pump();
    let first = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .expect("tab")
        .host
        .editor()
        .visible_lines()
        .start;
    assert_eq!(first, top as usize);
}

#[test]
fn a_markdown_file_opens_as_a_preview_from_a_link_and_in_the_editor_otherwise() {
    use ev_desk::feed::hit::Hit;
    use ev_ui::Click;
    use ev_ui::surface::SurfaceHit;
    let journal = common::journal(&[("links", "[guide](docs/guide.md#L3) [notes](notes.txt)")]);
    let (mut rig, bus) = Rig::with_bus(&journal);
    let (index, id, spans) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find_map(|(at, r)| match &*r.body {
                RowBody::Text(t) if t.spans.iter().any(|s| s.link.is_some()) => Some((
                    at,
                    r.id.0,
                    t.spans
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.link.is_some())
                        .map(|(n, _)| n)
                        .collect::<Vec<_>>(),
                )),
                _ => None,
            })
            .expect("the answer with links")
    };
    let click = |rig: &mut Rig, span: usize| {
        let click = Click {
            hit: SurfaceHit {
                index,
                id,
                present: true,
                hit: Some(Hit::Link(u32::try_from(span).expect("small")).id()),
                local: ev_draw::geom::Point::default(),
            },
            double: false,
        };
        rig.desk().feed_click(&click);
        rig.nudge();
    };
    click(&mut rig, spans[0]);
    rig.settle("the guide is asked for", |_| bus.file_calls().len() == 1);
    // long enough to scroll: line 3 (from 1) is "Paragraph 1."
    let guide = (1..80).fold(String::from("# Guide\n\n"), |mut out, n| {
        let _ = write!(out, "Paragraph {n}.\n\n");
        out
    });
    load(&mut rig, &bus, 0, &guide);
    wait_for_draw(&mut rig, "the companion paints the guide");
    let desk = rig.desk();
    let views = desk.views();
    let source = desk
        .preview_source(views.shown.unwrap())
        .expect("expected a companion preview tab");
    let Body::File(tab) = &views.get(source).unwrap().body else {
        panic!("expected a source editor tab");
    };
    assert_eq!(tab.identity.path, "docs/guide.md");
    assert_eq!(tab.mode, FileMode::Edit);
    // its line 3 (from 1) is the piece on top
    assert_eq!(
        rig.desk().shown_preview().and_then(MdPreview::top_line),
        Some(2)
    );
    // a text file opens in the editor from a link
    click(&mut rig, spans[1]);
    rig.settle("the notes are asked for", |_| bus.file_calls().len() == 2);
    assert!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .is_some_and(|t| t.mode == FileMode::Edit)
    );
    // opening the guide in the editor moves the cursor without replacing
    // the preview's handoff scroll when the requested line is already in view
    rig.desk().open_file("docs/guide.md", 9);
    rig.pump();
    let tab = rig.desk().file_tabs().shown_tab().expect("the guide");
    assert_eq!(tab.identity.path, "docs/guide.md");
    assert_eq!(
        tab.mode,
        FileMode::Edit,
        "opened another way, the editor shows"
    );
    let editor = tab.host.editor();
    assert_eq!(editor.document().line(), 8);
    assert_eq!(editor.visible_lines().start, 2);
}

#[test]
fn the_previews_own_rows_are_as_tall_as_their_estimate() {
    use ev_desk::feed::FeedPrepare;
    use ev_desk::md_preview::PreviewPrepare;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::geom::Scale;
    use ev_draw::text::{FixedShaper, ShapeCache};
    use ev_live::row::document::Field;
    use ev_ui::surface::{Prepare, PrepareCx};
    use std::sync::Arc;
    let shaper = FixedShaper;
    let prepare = PreviewPrepare {
        feed: FeedPrepare::new(
            ev_desk::theme::Styles::new(&shaper),
            Arc::new(ShapeCache::new(1 << 20)),
        ),
    };
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap, 1 << 16);
    let atlas = Atlas::default();
    let long = "a value long enough to be cut at the column's edge ".repeat(8);
    let rows = [
        PreviewRow::Field {
            id: 1,
            field: Arc::new(Field {
                key: "title".into(),
                value: "Plan".into(),
            }),
            first: true,
        },
        PreviewRow::Field {
            id: 2,
            field: Arc::new(Field {
                key: "a key longer than its column".into(),
                value: long.as_str().into(),
            }),
            first: false,
        },
        PreviewRow::Notice {
            id: 3,
            text: long.as_str().into(),
        },
    ];
    for width in [400.0, 900.0] {
        for row in &rows {
            let mut builder = ChunkBuilder::new();
            let mut cx = PrepareCx {
                builder: &mut builder,
                shaper: &shaper,
                atlas: &atlas,
                arena: &arena,
                scale: Scale(2.0),
                width,
            };
            let prepared = prepare.prepare(row, &mut cx);
            let estimate = prepare.estimate(row, width);
            assert_eq!(prepared.height, estimate, "at {width}");
            // one line each: the long value and note are cut, not wrapped
            assert!(
                prepared
                    .chunk
                    .texts()
                    .iter()
                    .all(|t| t.lines.lines.len() == 1)
            );
        }
    }
}

#[test]
fn height_only_resize_adopts_one_pending_preview_build() {
    let mut source = String::new();
    for n in 0..1024 {
        writeln!(source, "Paragraph {n}\n").unwrap();
    }
    for delta in [0.0, 120.0, -120.0] {
        let (mut rig, _) = with_file("large.md", &source);
        let gate = rig.desk().md_gate().clone();
        gate.hold(true);
        toggle(&mut rig);
        let preview = rig.desk().shown_preview().unwrap();
        assert!(preview.shown().is_none());
        let initial = preview.preparation().unwrap();

        rig.resize(common::WIDTH, common::HEIGHT + delta);
        assert_eq!(
            rig.desk().shown_preview().unwrap().preparation(),
            Some(initial)
        );

        let before = gate.posted();
        gate.pass(1);
        gate.wait_posted(before);
        rig.pump();
        let preview = rig.desk().shown_preview().unwrap();
        assert_eq!(
            preview.shown(),
            Some(initial.revision),
            "the first completed build must adopt after height delta {delta}"
        );
        assert!(preview.preparation().is_none());
        assert_eq!(gate.posted(), before + 1);
        shown(&mut rig);
        let preview = rig.desk().shown_preview().unwrap();
        let viewport = preview.view.surface().shown_viewport();
        assert_eq!(viewport.w, initial.width);
        assert_eq!(viewport.h, initial.height + delta);
        assert_eq!(preview.document().rows.len(), 1024);
        assert_eq!(painted(&mut rig).first().unwrap(), "Paragraph 0");
    }
}

#[test]
#[allow(clippy::float_cmp)] // the preparation key uses exact width and scale
fn pending_preview_still_rejects_incompatible_width_scale_and_theme() {
    for change in ["width", "scale", "theme"] {
        let (mut rig, _) = with_file("notes.md", "Wrapped paragraph words.\n");
        let gate = rig.desk().md_gate().clone();
        gate.hold(true);
        toggle(&mut rig);
        let initial = rig.desk().shown_preview().unwrap().preparation().unwrap();
        match change {
            "width" => rig.resize(1100.0, 800.0),
            "scale" => {
                rig.send(Event::Resized {
                    size: (1200.0, 800.0),
                    scale: 1.0,
                });
                rig.pump();
            }
            _ => {
                rig.send(Event::Appearance(ev_host::Appearance::Light));
                rig.nudge();
            }
        }
        assert_eq!(
            rig.desk().shown_preview().unwrap().preparation(),
            Some(initial)
        );
        let before = gate.posted();
        gate.pass(1);
        gate.wait_posted(before);
        rig.pump();
        let preview = rig.desk().shown_preview().unwrap();
        assert!(preview.shown().is_none(), "old {change} must not adopt");
        let next = preview.preparation().unwrap();
        assert!(next.ticket > initial.ticket);
        assert_eq!(next.revision, initial.revision);
        assert_eq!(next.height, initial.height);
        assert_eq!(next.width != initial.width, change == "width");
        assert_eq!(next.scale != initial.scale, change == "scale");
        assert_eq!(next.theme != initial.theme, change == "theme");
        gate.pass(1);
        gate.wait_posted(before + 1);
        shown(&mut rig);
        assert_eq!(gate.posted(), before + 2);
        assert_eq!(painted(&mut rig), ["Wrapped paragraph words."]);
    }
}

#[test]
fn height_only_resize_keeps_a_scrolled_reader_during_preview_and_split_edits() {
    use ev_host::Host as _;
    use ev_ui::surface::Anchor;

    let mut source = String::new();
    for n in 0..128 {
        writeln!(source, "Paragraph {n:03}.\n").unwrap();
    }
    for split in [false, true] {
        let (mut rig, _) = with_file("notes.md", &source);
        let gate = rig.desk().md_gate().clone();
        let initial_post = gate.posted();
        if split {
            rig.click_label("Split");
        } else {
            toggle(&mut rig);
        }
        gate.wait_posted(initial_post);
        shown(&mut rig);
        if !split {
            let wakes = common::wakes::Notifications::new();
            let search_waker = wakes.observe(rig.script.host().waker());
            rig.desk()
                .shown_preview_mut()
                .unwrap()
                .start_search(&search_waker);
            rig.nudge();
            rig.type_text("Paragraph 127");
            // Installing Find matches changes the reader state a build captures.
            // Finish Find first so only the height changes under the edit build.
            wakes.until(&mut rig, "the preview installed the Find match", |desk| {
                desk.shown_preview_mut()
                    .and_then(|preview| preview.search())
                    .is_some_and(|search| {
                        search.query() == "Paragraph 127"
                            && !search.scanning()
                            && search.current() == Some(0)
                    })
            });
        }
        rig.desk()
            .shown_preview_mut()
            .unwrap()
            .view
            .surface_mut()
            .scroll_to(Anchor::Tail);
        rig.nudge();

        gate.hold(true);
        type_in_editor(&mut rig, "Changed ");
        rig.nudge();
        let asked = rig.desk().shown_preview().unwrap().preparation().unwrap();
        rig.resize(1200.0, 920.0);
        let before = gate.posted();
        gate.pass(1);
        gate.wait_posted(before);
        rig.pump();
        assert_eq!(
            rig.desk().shown_preview().unwrap().shown(),
            Some(asked.revision)
        );
        shown(&mut rig);
        assert_eq!(gate.posted(), before + 1);
        let preview = rig.desk().shown_preview_mut().unwrap();
        let view = &preview.view;
        let viewport = view.surface().shown_viewport();
        let layout = view.layout().unwrap();
        assert_eq!(viewport.h, asked.height + 120.0);
        assert_eq!(layout.rows_in_view.end, 128);
        assert!((layout.scroll - (layout.content_height - viewport.h)).abs() < 1.0);
        if !split {
            assert_eq!(preview.search().unwrap().query(), "Paragraph 127");
        }
    }
}

#[test]
fn html_preview_shortcut_leaves_the_dirty_editor_intact() {
    let (mut rig, _) = with_file("report.HTML", "<h1>Report</h1>\n");
    let source = rig.desk().views().shown.unwrap();
    let tabs = rig.desk().views().len();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("<!-- unsaved -->");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let tab = rig.desk().views().shown_file().unwrap();
    assert!(tab.dirty());
    let doc = tab.host.editor().document();
    let (draft, cursor) = (doc.text(), doc.cursor());
    rig.preview_shortcut();
    if ev_host::native_browser_available() {
        assert_eq!(rig.desk().views().len(), tabs + 1);
        assert_ne!(rig.desk().views().shown, Some(source));
        assert!(rig.center_of("Back to source").is_some());
        rig.click_label("Back to source");
    } else {
        assert_eq!(
            rig.desk().notice(),
            Some("HTML preview needs the macOS browser.")
        );
    }
    let tab = rig.desk().views().shown_file().expect("source editor");
    assert_eq!(tab.serial, source);
    let doc = tab.host.editor().document();
    assert_eq!(doc.text(), draft);
    assert_eq!(doc.cursor(), cursor);
    assert!(tab.dirty());
    assert_eq!(rig.desk().views().len(), tabs);
}

#[cfg(target_os = "macos")]
#[test]
fn html_preview_native_return_respects_rebinding_and_preserves_dirty_source() {
    use ev_host::{BrowserEvent, BrowserEventKind, BrowserId, BrowserPreviewKey, BrowserShortcut};

    let keymap = ev_desk::shortcuts::Keymap::decode(Some(
        br#"{"app.inspector":null,"app.file_preview":"cmd-r"}"#,
    ))
    .unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &journal_titled("Docs", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("report.html", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, "<h1>Report</h1>\n");
    let source = rig.desk().views().shown.unwrap();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("<!-- unsaved -->");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let doc = rig
        .desk()
        .views()
        .shown_file()
        .unwrap()
        .host
        .editor()
        .document();
    let (draft, cursor) = (doc.text(), doc.cursor());

    rig.cmd('r', code::R);
    let preview = rig.desk().views().shown.unwrap();
    assert_ne!(preview, source);
    let event = |kind| {
        Event::Browser(BrowserEvent {
            id: BrowserId(preview),
            kind,
        })
    };
    // A native browser Reload and a stale default chord are not a return.
    rig.send(event(BrowserEventKind::Shortcut(BrowserShortcut::Reload)));
    rig.send(event(BrowserEventKind::ReturnToSource(BrowserPreviewKey {
        key: Key::char('v'),
        modifiers: Modifiers::META | Modifiers::SHIFT,
        physical: Some(code::V),
    })));
    rig.pump();
    assert_eq!(rig.desk().views().shown, Some(preview));

    rig.send(event(BrowserEventKind::ReturnToSource(BrowserPreviewKey {
        key: Key::char('r'),
        modifiers: Modifiers::META,
        physical: Some(code::R),
    })));
    rig.pump();
    let tab = rig
        .desk()
        .views()
        .shown_file()
        .expect("source after native return");
    assert_eq!(tab.serial, source);
    assert!(tab.dirty());
    let doc = tab.host.editor().document();
    assert_eq!((doc.text(), doc.cursor()), (draft, cursor));
}

#[cfg(target_os = "macos")]
#[test]
fn html_preview_closes_with_the_clean_source() {
    let (mut rig, _) = with_file("report.html", "<h1>Report</h1>");
    let source = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    assert_ne!(source, preview);
    rig.desk().close_view(source);
    rig.nudge();
    assert!(rig.desk().views().get(source).is_none());
    assert!(rig.desk().views().get(preview).is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn html_preview_discard_retires_the_tab_but_keeps_the_worker_slot_until_reply() {
    use ev_desk::wiring::Mail;
    use ev_host::Host as _;

    let keymap =
        ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.file_preview":"ctrl-f8"}"#)).unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &journal_titled("Docs", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("report.html", 0);
    rig.settle("source requested", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, "<h1>Report</h1>\n");
    let source = rig.desk().views().shown.unwrap();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    // This raw shortcut must snapshot text queued in the same frame.
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("<!-- unsaved -->".into()),
        ev_host::Time::default(),
    ));
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::F(8)).with_modifiers(Modifiers::CTRL),
    ));
    assert!(rig.script.frame(rig.window));
    let preview = rig.desk().views().shown.unwrap();
    assert_ne!(source, preview);

    // Hold the answer outside the inbox while the draft is discarded.
    let inbox = rig.desk().inbox().clone();
    let waker = rig.script.host().waker();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let held = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut other = Vec::new();
            loop {
                inbox.wait_for_mail().await;
                while let Some(reply) = inbox.pop() {
                    if let Mail::HtmlPreview(serial, html) = &reply {
                        assert_eq!(*serial, preview);
                        assert!(html.contains("unsaved"));
                        for mail in other {
                            inbox.push(mail, &waker);
                        }
                        return reply;
                    }
                    other.push(reply);
                }
            }
        })
        .await
        .expect("HTML reply")
    });
    rig.nudge();
    rig.desk().close_view(source);
    rig.nudge();
    assert!(rig.desk().views().get(preview).is_some());
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(source).is_none());
    assert!(rig.desk().views().get(preview).is_none());

    rig.desk().open_file("report.html", 0);
    rig.settle("reopened source", |_| bus.file_calls().len() == 2);
    load(&mut rig, &bus, 1, "<h1>Saved</h1>");
    let reopened = rig.desk().views().shown.unwrap();
    assert_ne!(source, reopened);
    rig.key(Key::F(8), Modifiers::CTRL, 0);
    assert_eq!(rig.desk().views().shown, Some(reopened));
    assert_eq!(
        rig.desk().notice(),
        Some("An HTML snapshot is still preparing.")
    );
    inbox.push(held, &waker);
    rig.nudge();
    assert!(rig.desk().views().get(preview).is_none());
    rig.key(Key::F(8), Modifiers::CTRL, 0);
    assert_ne!(rig.desk().views().shown, Some(reopened));
    rig.click_label("Back to source");
    assert_eq!(rig.desk().views().shown, Some(reopened));
}
