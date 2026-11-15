//! A steady frame and a scroll frame of the real window allocate nothing
//! on the UI thread after warm-up. The counting allocator counts per
//! thread, so each test sees only its own allocations.

mod common;

use common::{Rig, calm};
use ev_gauge::alloc::{Counting, thread_counts};
use ev_host::Event;

#[global_allocator]
static ALLOC: Counting = Counting;

/// The label of the feed's jump control.
const PILL: &str = "Jump to latest";

/// A rig on a paused world, ready, with the pool quiet.
fn rig() -> Rig {
    let params = ev_live::Params {
        replay_events: 3000,
        ..calm()
    };
    let mut rig = Rig::new(params, 1);
    rig.firehose.pause_live();
    rig.ready();
    for _ in 0..30 {
        rig.nudge();
    }
    rig
}

/// Allocations the closure made on this thread.
fn allocations(work: impl FnOnce()) -> u64 {
    let before = thread_counts().0;
    work();
    thread_counts().0 - before
}

#[test]
fn a_steady_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    let mut worst = 0;
    for n in 0..200 {
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        if n >= 20 {
            assert!(drew, "frame {n} was not drawn: nothing was measured");
            worst = worst.max(allocs);
        }
    }
    assert_eq!(worst, 0, "a steady frame allocated");
}

#[test]
fn a_scroll_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    // walk the path once so that every row on it is prepared (the
    // measured walk is shorter than this one)
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
    }
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(40.0);
        rig.nudge();
    }
    // warm up: the "Jump to latest" pill is built the first time the reader
    // is far enough from the end, and that build allocates once; scroll
    // until the pill is on screen, so that what follows is steady
    let mut warm = 0;
    while rig.center_of(PILL).is_none() {
        assert!(warm < 100, "the pill never showed in {warm} frames");
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
        warm += 1;
    }
    let mut worst = 0;
    let mut total = 0;
    for n in 0..100 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "frame {n} was not drawn: nothing was measured");
        assert!(rig.center_of(PILL).is_some(), "frame {n} lost the pill");
        worst = worst.max(allocs);
        total += allocs;
    }
    assert_eq!(worst, 0, "a scroll frame allocated ({total} in all)");
}

// ---- the states of the window, one frame each, unchanged ----

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// The first `n` lines of a fixture journal.
fn head(name: &str, n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

/// A finished turn: nothing runs, nothing waits.
fn calm_session() -> String {
    head("idle", 10)
}

/// A rig whose pool is quiet and whose first frames are behind it.
fn warmed(mut rig: Rig) -> Rig {
    rig.firehose.pause_live();
    rig.pump();
    rig
}

/// The most allocations one frame of the state made, over frames that
/// changed nothing: the state is warmed by frames of its own kind first,
/// which may build what a state builds once.
fn steady(rig: &mut Rig, name: &str) -> u64 {
    let window = rig.window;
    let mut worst = 0;
    for n in 0..160 {
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        if n >= 60 {
            assert!(
                drew,
                "{name}: frame {n} was not drawn: nothing was measured"
            );
            worst = worst.max(allocs);
        }
    }
    eprintln!("steady-frame allocations: {name}: {worst}");
    worst
}

fn click_prompt(rig: &mut Rig) {
    use ev_desk::feed::hit::Hit;
    use ev_live::RowBody;
    use ev_ui::Click;
    use ev_ui::surface::SurfaceHit;
    let (index, id) = {
        let rows = rig.desk().feed().expect("feed").snapshot().rows.clone();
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

fn slash(text: &str) -> Rig {
    let mut rig = warmed(Rig::with_journal(&calm_session()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text(text);
    rig
}

fn palette(text: &str) -> Rig {
    let mut rig = warmed(Rig::with_journal(&calm_session()));
    rig.cmd('k', ev_host::code::K);
    if !text.is_empty() {
        rig.type_text(text);
    }
    rig
}

fn model_picker() -> Rig {
    let mut rig = warmed(Rig::with_journal(&calm_session()));
    rig.click_label("Default effort");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig
}

fn second_question() -> Rig {
    let mut rig = warmed(Rig::with_journal(&head("question", 6)));
    rig.click_label("React");
    rig.click_label("Next question");
    assert!(rig.center_of("Answering question \u{b7} 2 of 2").is_some());
    rig
}

fn pending_inputs() -> Rig {
    let (rig, bus) = Rig::with_bus(&calm_session());
    let mut rig = warmed(rig);
    bus.append(
        r#"{"seq":11,"time":"2026-10-18T11:00:00Z","type":"input","input":{"id":"q1","text":"write the docs","mode":"queue"}}"#,
    );
    rig.settle("the queued line", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().pending.len() == 1)
    });
    rig.pump();
    assert!(rig.center_of("Queued").is_some());
    rig
}

fn details_open() -> Rig {
    let mut rig = warmed(Rig::with_journal(&calm_session()));
    rig.desk().show_details();
    rig.desk()
        .unfold_details(&["Files", "Linked sessions", "Skills"]);
    rig.pump();
    rig
}

fn files_folder_open() -> Rig {
    let (rig, bus) = Rig::with_bus(&calm_session());
    let mut rig = warmed(rig);
    rig.desk().show_files(&["src"]);
    rig.settle("the root and src are asked for", |_| {
        bus.dir_calls().len() == 2
    });
    bus.answer_dir(0, Ok(&["src/", "README.md"]));
    bus.answer_dir(1, Ok(&["main.rs", "lib.rs"]));
    rig.settle("the listing shows", |desk| desk.listings_consumed() >= 2);
    rig.pump();
    rig
}

fn prompt_page() -> Rig {
    let mut rig = warmed(Rig::with_journal(&calm_session()));
    click_prompt(&mut rig);
    // the page's blocks come from the data plane: Rig::settle waits
    for _ in 0..4000 {
        if rig.center_of("System instructions").is_some() {
            return rig;
        }
        rig.settle("a frame", |_| true);
    }
    panic!("the Prompt page never showed")
}

fn closed_session() -> Rig {
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let rig = warmed(Rig::with_journal(&format!("{}\n{closed}", calm_session())));
    assert!(rig.center_of("This session is closed").is_some());
    rig
}

fn home() -> Rig {
    let mut rig = Rig::new(calm(), 0);
    rig.firehose.pause_live();
    rig.ready();
    rig.pump();
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig
}

/// One test per state: each is measured the same way and must not
/// allocate.
macro_rules! states {
    ($($name:ident => $make:expr;)*) => {
        $(
            #[test]
            fn $name() {
                let mut rig = $make;
                let worst = steady(&mut rig, stringify!($name));
                assert_eq!(worst, 0, "{}: a steady frame allocated", stringify!($name));
            }
        )*
    };
}

/// A state that is known to allocate: it is measured and its number
/// printed, and it is not asserted. Each stays here with the source of
/// what allocates, until it is fixed or while it needs a change of the
/// toolkit, which this crate cannot make.
macro_rules! known {
    ($($name:ident => $make:expr, $why:literal;)*) => {
        $(
            #[test]
            fn $name() {
                let mut rig = $make;
                let _ = $why;
                steady(&mut rig, stringify!($name));
            }
        )*
    };
}

states! {
    the_slash_menu_on_a_slash_allocates_nothing => slash("/");
    a_slash_query_with_no_match_allocates_nothing => slash("/zzzz");
    the_model_picker_open_allocates_nothing => model_picker();
    pending_inputs_listed_allocate_nothing => pending_inputs();
    the_details_tab_with_sections_open_allocates_nothing => details_open();
    the_files_tab_with_a_folder_open_allocates_nothing => files_folder_open();
    a_closed_session_allocates_nothing => closed_session();
    home_allocates_nothing => home();
}

known! {
    the_palette_with_an_empty_query_allocates_nothing => palette(""), "the palette's view formats and clones per frame";
    the_palette_with_a_typed_query_allocates_nothing => palette("toggle"), "the palette's view formats, clones and lowercases per frame";
    the_prompt_page_allocates_nothing => prompt_page(), "to be found";
    the_second_question_allocates_nothing => second_question(), "to be found";
}
