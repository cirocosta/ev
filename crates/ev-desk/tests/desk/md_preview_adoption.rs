//! Actual post-layout geometry, reader state and complete index lifetime
//! bound the handoff from a filled worker surface to the visible preview.

use std::fmt::Write as _;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use crate::common::Rig;
use crate::md_preview::{load, painted, shown, toggle, with_file};
use ev_desk::md_preview::Preparation;
use ev_desk::wiring::Mail;
use ev_host::{Event, Key, KeyEvent, KeyState, TextEvent, Waker, code};

fn text(prefix: &str) -> String {
    let mut text = String::new();
    for n in 0..700 {
        writeln!(text, "{prefix} paragraph {n}.\n").expect("string");
    }
    text
}

fn replace(rig: &mut Rig, text: String) {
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
            text,
            range: (0, len),
        },
        Some(0..len),
        &cx,
    );
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
    doc.goto_line(0);
}

fn preparing(rig: &mut Rig) -> Preparation {
    rig.desk()
        .shown_preview()
        .expect("preview")
        .preparation()
        .expect("build")
}

fn posted(rig: &mut Rig) {
    let gate = rig.desk().md_gate().clone();
    let before = gate.posted();
    gate.pass(1);
    gate.wait_posted(before);
}

fn queued_edit(rig: &mut Rig, source: String) -> (u64, Preparation) {
    let shown = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .shown()
        .expect("shown");
    rig.desk().md_gate().hold(true);
    replace(rig, source);
    rig.nudge();
    let asked = preparing(rig);
    posted(rig);
    (shown, asked)
}

struct ThemeOnce(bool);

impl ev_desk::meter::Script for ThemeOnce {
    fn frame(
        &mut self,
        desk: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        desk.set_dark(ui, self.0);
    }
}

#[test]
fn reload_fences_an_answer_with_the_same_buffer_revision() {
    let (mut rig, bus) = with_file("README.md", "First load.\n");
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    rig.click_label("Split");
    let first = preparing(&mut rig);
    assert_eq!(first.revision, 0);
    let reload = |rig: &mut Rig, read, contents| {
        let tab = rig.desk().shown_file_tab_mut().expect("file");
        let generation = tab.host.editor().files.generation;
        tab.host.start();
        rig.settle("the reload is requested", |_| {
            bus.file_calls().len() == read + 1
        });
        load(rig, &bus, read, contents);
        let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
        assert_eq!(editor.files.generation, generation + 1);
        assert_eq!(editor.document().buffer().revision(), 0);
    };

    reload(&mut rig, 1, "Second load.\n");
    assert_eq!(preparing(&mut rig), first);
    posted(&mut rig);
    rig.pump();
    assert_eq!(rig.desk().shown_preview().unwrap().shown(), None);
    let second = preparing(&mut rig);
    assert!(second.ticket > first.ticket);
    assert_eq!(second.revision, 0);
    posted(&mut rig);
    shown(&mut rig);
    assert_eq!(painted(&mut rig), ["Second load."]);

    reload(&mut rig, 2, "Third load.\n");
    assert_eq!(
        painted(&mut rig),
        ["Second load."],
        "keep the last proven rows while the new load builds"
    );
    assert!(preparing(&mut rig).ticket > second.ticket);
    posted(&mut rig);
    gate.hold(false);
    shown(&mut rig);
    assert_eq!(painted(&mut rig), ["Third load."]);
}

#[test]
fn queued_answers_wait_for_actual_sidebar_resize_scale_and_theme_geometry() {
    // a change of height alone is not here: the worker indexes by width,
    // and its build still fits (see `md_preview`'s height-only case).
    for change in 0..5 {
        let (mut rig, _bus) = with_file("README.md", &text("before"));
        toggle(&mut rig);
        shown(&mut rig);
        let (old, asked) = queued_edit(&mut rig, text("after"));
        match change {
            0 => rig.desk().set_sidebar_open(false),
            1 => rig.desk().set_sidebar_width(390.0),
            2 => rig.send(Event::Resized {
                size: (1000.0, 800.0),
                scale: 2.0,
            }),
            3 => rig.send(Event::Resized {
                size: (1200.0, 800.0),
                scale: 1.0,
            }),
            4 => {
                let dark = !rig.desk().dark();
                rig.desk().set_script(Box::new(ThemeOnce(dark)));
            }
            _ => unreachable!(),
        }
        rig.nudge();
        assert_eq!(
            rig.desk().shown_preview().expect("preview").shown(),
            Some(old),
            "change {change}: the queued build must not install"
        );
        let next = preparing(&mut rig);
        assert!(next.ticket > asked.ticket);
        let geometry = |p: Preparation| (p.width, p.height, p.scale, p.theme);
        assert_ne!(geometry(next), geometry(asked), "change {change}");
        assert_eq!(
            next.width,
            rig.desk()
                .shown_preview()
                .expect("preview")
                .view
                .surface()
                .estimate_width(),
            "new job uses current actual width"
        );
        rig.desk().md_gate().hold(false);
        shown(&mut rig);
    }
}

#[test]
fn initial_queued_answer_uses_preparing_area_after_sidebar_changes() {
    for hide in [true, false] {
        let (mut rig, _bus) = with_file("README.md", &text("initial"));
        rig.desk().md_gate().hold(true);
        toggle(&mut rig);
        let first = preparing(&mut rig);
        assert_eq!(rig.desk().shown_preview().expect("preview").shown(), None);
        posted(&mut rig);
        if hide {
            rig.desk().set_sidebar_open(false);
        } else {
            rig.desk().set_sidebar_width(390.0);
        }
        rig.nudge();
        let next = preparing(&mut rig);
        let preview = rig.desk().shown_preview().expect("preview");
        assert_eq!(
            preview.shown(),
            None,
            "the old-area initial answer was rejected"
        );
        assert_eq!(preview.words(), Some(ev_desk::md_preview::PREPARING));
        assert!(preview.document().is_empty());
        assert!(next.ticket > first.ticket);
        assert_ne!(next.width, first.width);
        assert_eq!(next.height, first.height);
        rig.desk().md_gate().hold(false);
        shown(&mut rig);
        assert_eq!(
            rig.desk()
                .shown_preview()
                .expect("preview")
                .view
                .surface()
                .estimate_width(),
            next.width,
            "first content uses the measured Preparing area"
        );
    }
}

fn post_again(rig: &mut Rig, mail: Mail) {
    let waker = Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
    rig.desk().inbox().push(mail, &waker);
}

#[test]
fn duplicate_empty_payload_cannot_clear_the_next_asked_ticket() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    toggle(&mut rig);
    shown(&mut rig);
    let (old, _) = queued_edit(&mut rig, text("after"));
    let mail = rig.desk().inbox().pop().expect("posted answer");
    let Mail::MdPreview(tab, answer) = &mail else {
        panic!("expected preview answer")
    };
    let duplicate = Mail::MdPreview(*tab, answer.clone());
    post_again(&mut rig, mail);
    rig.desk().set_sidebar_open(false);
    rig.nudge();
    let next = preparing(&mut rig);
    post_again(&mut rig, duplicate);
    rig.nudge();
    assert_eq!(preparing(&mut rig), next);
    assert_eq!(
        rig.desk().shown_preview().expect("preview").shown(),
        Some(old)
    );
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
}

#[test]
fn find_changes_during_a_fill_keep_the_old_document_until_a_current_build() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    toggle(&mut rig);
    shown(&mut rig);
    let old = rig.desk().shown_preview().expect("preview").shown();
    rig.desk().md_gate().hold(true);
    replace(&mut rig, text("after"));
    rig.nudge();
    let asked = preparing(&mut rig);
    rig.cmd('f', code::F);
    rig.type_text("before");
    rig.settle("find finishes over old accepted rows", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && s.set().len() == 700)
    });
    posted(&mut rig);
    rig.pump();
    assert_eq!(rig.desk().shown_preview().expect("preview").shown(), old);
    assert!(preparing(&mut rig).ticket > asked.ticket);
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
    rig.settle("find rescans accepted replacement", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && !s.is_stale() && s.set().is_empty())
    });
}

#[test]
fn hidden_candidate_keeps_its_ticket_until_shown() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    toggle(&mut rig);
    shown(&mut rig);
    let (_, asked) = queued_edit(&mut rig, text("after"));
    let first = rig.desk().file_tabs().shown_tab().expect("file").serial;
    rig.desk().open_file("other.txt", 0);
    rig.nudge();
    let hidden = rig
        .desk()
        .file_tabs()
        .iter()
        .find(|tab| tab.serial == first)
        .and_then(|tab| tab.preview.as_ref())
        .expect("hidden preview");
    assert_eq!(hidden.preparation(), Some(asked));
    rig.desk().open_file_as("README.md", 0, true);
    rig.desk().md_gate().hold(false);
    rig.nudge();
    shown(&mut rig);
}

#[test]
fn desk_teardown_retires_a_hidden_candidate_with_its_installed_preview() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    let gate = rig.desk().md_gate().clone();
    let documents = gate.document_drops();
    toggle(&mut rig);
    shown(&mut rig);
    rig.settle("initial wrapper retired", |desk| {
        desk.preview_retirement_stats().pending == 0
    });
    let drops = gate.build_drops();
    let old = Arc::downgrade(rig.desk().shown_preview().expect("preview").document());
    queued_edit(&mut rig, text("after"));
    let built = gate.last_build().expect("candidate witness");
    rig.desk().open_file("other.txt", 0);
    rig.nudge();
    assert!(built.upgrade().is_some());
    rig.desk().hold_preview_retirement(true);
    let caller = std::thread::current().id();
    drop(rig);
    assert_ne!(
        drops
            .recv_timeout(Duration::from_secs(10))
            .expect("hidden candidate index"),
        caller
    );
    for _ in 0..2 {
        assert_ne!(
            documents
                .recv_timeout(Duration::from_secs(10))
                .expect("installed and candidate documents"),
            caller
        );
    }
    assert!(old.upgrade().is_none());
    assert!(built.upgrade().is_none());
}

#[test]
fn stale_and_displaced_surface_indices_wait_for_worker_retirement() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    toggle(&mut rig);
    shown(&mut rig);
    rig.settle("initial built wrapper retired", |desk| {
        desk.preview_retirement_stats().pending == 0
    });
    let drops = rig.desk().md_gate().build_drops();
    let (old, _) = queued_edit(&mut rig, text("after"));
    let build = rig.desk().md_gate().last_build().expect("build witness");
    rig.desk().hold_preview_retirement(true);
    rig.desk().set_sidebar_open(false);
    rig.nudge();
    assert_eq!(
        rig.desk().shown_preview().expect("preview").shown(),
        Some(old)
    );
    assert!(build.upgrade().is_some());
    assert!(
        drops.try_recv().is_err(),
        "the full index is still retained"
    );
    rig.desk().hold_preview_retirement(false);
    let caller = std::thread::current().id();
    assert_ne!(
        drops
            .recv_timeout(Duration::from_secs(10))
            .expect("stale build drop"),
        caller
    );
    assert!(build.upgrade().is_none());

    // the next accepted wrapper contains the displaced old index/list
    rig.settle("stale built wrapper retired", |desk| {
        desk.preview_retirement_stats().pending == 0
    });
    rig.desk().hold_preview_retirement(true);
    posted(&mut rig);
    let build = rig
        .desk()
        .md_gate()
        .last_build()
        .expect("replacement witness");
    rig.pump();
    assert!(build.upgrade().is_some());
    assert_eq!(rig.desk().preview_retirement_stats().pending, 1);
    assert!(drops.try_recv().is_err());
    rig.desk().hold_preview_retirement(false);
    assert_ne!(
        drops
            .recv_timeout(Duration::from_secs(10))
            .expect("displaced index drop"),
        caller
    );
    assert!(build.upgrade().is_none());
    shown(&mut rig);
}

#[test]
fn missing_preview_answer_retires_its_full_built_index_on_the_worker() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    let gate = rig.desk().md_gate().clone();
    let drops = gate.build_drops();
    gate.hold(true);
    toggle(&mut rig);
    let serial = rig.desk().file_tabs().shown_tab().expect("file").serial;
    rig.desk().close_view(serial);
    rig.nudge();
    rig.settle("the empty view was retired", |desk| {
        desk.preview_retirement_stats().pending == 0
    });
    rig.desk().hold_preview_retirement(true);
    posted(&mut rig);
    let build = gate.last_build().expect("filled index witness");
    rig.pump();
    assert!(build.upgrade().is_some());
    assert!(drops.try_recv().is_err());
    rig.desk().hold_preview_retirement(false);
    assert_ne!(
        drops
            .recv_timeout(Duration::from_secs(10))
            .expect("unclaimed index drop"),
        std::thread::current().id()
    );
    assert!(build.upgrade().is_none());
}

fn hit(desk: &ev_desk::app::Desk, hit: ev_desk::feed::hit::Hit) -> Option<ev_draw::geom::Point> {
    use ev_draw::geom::Point;
    let preview = desk.shown_preview()?;
    for row in preview.view.surface().shown_rows() {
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

#[test]
fn source_and_pan_changes_during_a_fill_invalidate_its_reader_state() {
    use ev_desk::feed::hit::Hit;
    let mut chain = String::new();
    for n in 0..30 {
        writeln!(chain, "A{n} --> A{};", n + 1).expect("string");
    }
    let source = format!("```mermaid\nflowchart LR\n{chain}```\n\n{}", text("before"));
    let (mut rig, _bus) = with_file("README.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    rig.settle("wide diagram has pan control", |desk| {
        hit(desk, Hit::Pan(true)).is_some()
    });
    let old = rig.desk().shown_preview().expect("preview").shown();
    rig.desk().md_gate().hold(true);
    replace(&mut rig, source.replace("before", "after"));
    rig.nudge();
    let first = preparing(&mut rig);
    let at = hit(rig.desk(), Hit::Pan(true)).expect("pan control");
    rig.click(at.x, at.y);
    let pans = Arc::clone(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .pans(),
    );
    assert!(pans.values().any(|pan| *pan > 0.0));
    posted(&mut rig);
    rig.pump();
    assert_eq!(rig.desk().shown_preview().expect("preview").shown(), old);
    assert!(preparing(&mut rig).ticket > first.ticket);
    let at = hit(rig.desk(), Hit::Source).expect("source control");
    rig.click(at.x, at.y);
    posted(&mut rig);
    rig.pump();
    assert_eq!(rig.desk().shown_preview().expect("preview").shown(), old);
    let sources = Arc::clone(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources(),
    );
    assert_eq!(sources.len(), 1);
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
    let feed = rig.desk().shown_preview().expect("preview").list().feed();
    assert!(Arc::ptr_eq(feed.sources(), &sources));
    assert!(Arc::ptr_eq(feed.pans(), &pans));
}

#[test]
fn broad_adoption_keeps_the_visible_anchor_and_unchanged_chunk() {
    let (mut rig, _bus) = with_file("README.md", &text("before"));
    toggle(&mut rig);
    shown(&mut rig);
    rig.desk()
        .shown_preview_mut()
        .expect("preview")
        .show_line(600);
    rig.nudge();
    let (id, y, chunk) = {
        let row = rig
            .desk()
            .shown_preview()
            .expect("preview")
            .view
            .surface()
            .shown_rows()
            .find(|row| row.index == 300)
            .expect("anchor row");
        (
            row.id,
            row.rect.y,
            std::ptr::from_ref(row.chunk.expect("prepared")),
        )
    };
    let mut source = String::new();
    for n in 0..100 {
        writeln!(source, "inserted {n}\n").expect("string");
    }
    for n in 0..700 {
        let prefix = if (300..330).contains(&n) {
            "before"
        } else {
            "after"
        };
        writeln!(source, "{prefix} paragraph {n}.\n").expect("string");
    }
    queued_edit(&mut rig, source);
    rig.pump();
    let row = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .view
        .surface()
        .shown_rows()
        .find(|row| row.id == id)
        .expect("same anchor");
    assert_eq!(row.rect.y, y, "insertion above does not move the reader");
    assert_eq!(std::ptr::from_ref(row.chunk.expect("prepared")), chunk);
    assert_eq!(
        rig.desk().shown_preview().expect("preview").top_line(),
        Some(800)
    );
}

#[test]
fn refusal_and_empty_keep_the_requested_source_line_for_usable_content() {
    let (mut rig, _bus) = with_file("README.md", &"word\n".repeat(4100));
    rig.desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .scroll_to_line(1000);
    rig.nudge();
    rig.desk().md_gate().hold(true);
    toggle(&mut rig);
    let area = preparing(&mut rig);
    posted(&mut rig);
    rig.pump();
    assert!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .failed()
            .is_some()
    );
    replace(&mut rig, String::new());
    rig.nudge();
    let empty = preparing(&mut rig);
    assert_eq!((empty.width, empty.height), (area.width, area.height));
    posted(&mut rig);
    rig.pump();
    assert_eq!(
        rig.desk().shown_preview().expect("preview").words(),
        Some(ev_desk::md_preview::EMPTY)
    );
    replace(&mut rig, text("usable"));
    rig.nudge();
    let content = preparing(&mut rig);
    assert_eq!((content.width, content.height), (area.width, area.height));
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
    assert_eq!(
        rig.desk().shown_preview().expect("preview").top_line(),
        Some(1000)
    );
    queued_edit(&mut rig, "word\n".repeat(4100));
    rig.pump();
    let preview = rig.desk().shown_preview().expect("preview");
    assert!(preview.failed().is_some());
    assert!(
        preview.view.surface().is_empty(),
        "refusal removes the full old index"
    );
}
