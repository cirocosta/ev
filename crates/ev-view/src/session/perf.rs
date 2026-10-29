//! Cases for `ev-view perf` on a long session built from a recorded one:
//! the work each event costs the model, Markdown parsed as an answer
//! streams, Mermaid diagrams laid out and scrolled past, and frames of
//! the real session view drawn in a hidden window: the transcript, a
//! streaming answer, and the timeline.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hint::black_box;
use std::rc::Rc;

use ev_client::Signal;
use ev_protocol::{Entry, Event, Item, TYPE_TURN_START, Transcript};
use gpui::{App, AppContext as _, Entity, WindowHandle, px};
use serde_json::{Value, json};

use super::rows::{Folds, Row, ToolCache, shaped_rows_with_originals, wanted_children};
use super::{Child, Key, SessionView};
use crate::bench::{self, Case, Sample, Timer};
use crate::feed::Followed;
use crate::{flame, summary, tools};

pub const CASES: &[Case] = &[
    Case::new("terminal.append", 8_333, terminal_append),
    Case::new("program.collapsed", 8_333, |cx| program_frames(cx, None)),
    Case::new("program.source", 8_333, |cx| program_frames(cx, Some(true))),
    Case::new("program.value", 8_333, |cx| program_frames(cx, Some(false))),
    // real cards, including a result larger than the inspection budget.
    Case::new("mcp.collapsed", 8_333, |cx| mcp_frames(cx, false, false)),
    Case::new("mcp.expanded", 16_667, |cx| mcp_frames(cx, true, false)),
    Case::new("mcp.pending", 8_333, |cx| mcp_frames(cx, false, true)),
    // scroll real file-output previews, plus unchanged presentation controls.
    Case::new("output.compact", 8_333, |cx| {
        output_frames(cx, 200, true, false)
    }),
    Case::new("output.short", 8_333, |cx| {
        output_frames(cx, 12, true, false)
    }),
    Case::new("output.folded", 8_333, |cx| {
        output_frames(cx, 200, false, false)
    }),
    Case::new("output.full", 16_667, |cx| {
        output_frames(cx, 200, true, true)
    }),
    // opening a long session should feel instant.
    Case::new("model.load", 150_000, load),
    // the replay that opening it feeds the view: fold, rows and summary.
    Case::new("session.open", 150_000, session_open),
    // the replay's NDJSON decoded into events, as a follow reads it.
    Case::new("session.decode", 150_000, session_decode),
    // the replay then the live mark that ends it, which opens the turns
    // a reader arrives to, and the window's first frame after it.
    Case::new("session.replayed", 150_000, session_replayed),
    Case::new("session.prefold", 150_000, session_prefold),
    Case::new("session.read_fold", 150_000, session_read_fold),
    Case::new("session.read_then_fold", 150_000, session_read_then_fold),
    Case::new("subagent.fold", 150_000, subagent_fold),
    // the long session in a window, its 4 shown subagents streaming
    // answers in turn: each frame applies a child's text and draws.
    Case::new("subagent.stream", 8_333, subagent_stream),
    Case::new("subagent.live", 4_000, subagent_live),
    Case::new("session.first_frame", 50_000, session_first_frame),
    // half a frame at 120 Hz, leaving the rest to layout and paint.
    Case::new("model.update.live", 4_000, |_| updates(Mode::Live)),
    Case::new("model.update.open", 4_000, |_| updates(Mode::Open)),
    Case::new("model.update.timeline", 4_000, |_| updates(Mode::Timeline)),
    // unbatched status updates through the real live view, not the
    // whole-history rebuild of model.update: apply plus the frame.
    Case::new("session.status.open", 8_333, |cx| status_frames(cx, false)),
    Case::new("session.status.folded", 8_333, |cx| status_frames(cx, true)),
    Case::new("markdown.stream", 1_000, |_| stream_markdown(60)),
    // a long table takes about 0.3 ms to parse and lay out.
    Case::new("table.layout", 2_000, table_layout),
    Case::new("table.stream", 1_000, table_stream),
    // large answers: prose, lists, quotes, tables, and long code blocks.
    Case::new("markdown.scroll", 8_333, markdown_scroll),
    // a key typed in the box below 4 large answers: the box changes,
    // the transcript above it does not.
    Case::new("composer.type", 8_333, composer_type),
    Case::new("composer.model_menu", 8_333, composer_model_menu),
    // a dictation's words arriving in the box below 4 large answers:
    // each preview replaces the provisional words, like a key.
    Case::new("dictation.preview", 8_333, dictation_preview),
    // frames: a frame at 120 Hz is 8.3 ms, all of it for the slowest.
    Case::new("transcript.first_frame", 50_000, transcript_first_frame),
    Case::new("transcript.scroll", 8_333, transcript_scroll),
    // the same with every inspector section open over a plan of 60
    // steps, 60 subagents and 200 files: each frame lays out every row
    // of the inspector: about 7 ms on a quiet machine, against 1.1 ms
    // for transcript.scroll.
    Case::new("inspector.scroll", 16_667, inspector_scroll),
    Case::new("inspector.milestones", 8_333, inspector_milestones),
    // opening and folding the inspector's skills over a catalog of 300,
    // more than any real one: each group stops at 50 rows.
    Case::new("inspector.skills", 8_333, inspector_skills),
    // folding a turn near the end of the long session, every turn open:
    // the rows of that turn on are laid out again, and the frame after.
    Case::new("transcript.toggle", 8_333, transcript_toggle),
    // the pointer moving between two messages of the long session: the
    // fork control moves with it, and the transcript draws again.
    Case::new("transcript.fork_hover", 8_333, transcript_fork_hover),
    // a frame lays out only the blocks of the answer in view: about 1 ms.
    Case::new("session.stream", 12_000, session_stream),
    // the same frames, and scrolling, drawn as the display shows them:
    // the renderer's upload and encoding with the frame, and the GPU's
    // time in its own column.
    Case::new("render.stream", 12_000, |cx| {
        stream_frames(cx, bench::render)
    }),
    Case::new("render.scroll", 8_333, |cx| {
        scroll_frames(cx, bench::render)
    }),
    // the last frame shown again unchanged, as each frame is for a second
    // after input.
    Case::new("render.represent", 8_333, render_represent),
    // a second of a compaction attempt in the running turn: the elapsed
    // clock under its rule line ticks.
    Case::new("session.compacting", 4_000, session_compacting),
    // the frame in which a streamed answer of some 20 KB lands as its
    // message and is laid out whole: a hitch live (17 ms in the app).
    Case::new("session.settle", 50_000, session_settle),
    // every frame from the one in which an answer lands until its column
    // stops asking for more: a streamed block of some 25 KB, as a model
    // writes in 30 s, and a 300 KB answer of prose, code, tables and
    // diagrams.
    Case::new("session.settle_25k", 16_667, |cx| {
        settle_frames(cx, &streamed_block(25 * 1024), SETTLES)
    }),
    Case::new("session.settle_300k", 16_667, |cx| {
        settle_frames(cx, &big_answer(300 * 1024), BIG_SETTLES)
    }),
    // the first frame of a session that holds that 300 KB answer.
    Case::new("session.open_300k", 50_000, session_open_300k),
    // each frame that opens the timeline lays out what it has time for:
    // about 7 ms the frame, over some ten frames on this session.
    Case::new("timeline.first_frame", 8_333, timeline_first_frame).allocs_ungated(),
    // all of those frames: the timeline of the long session complete.
    Case::new("timeline.open", 50_000, timeline_open).allocs_vary(0.05),
    // an event places only the running turn and paints a bounded number
    // of quads: about 2 ms on this session.
    Case::new("timeline.live", 8_333, timeline_live),
    // diagrams: the examples take 5 to 70 us to lay out; one near the
    // input limits may take a frame or two, once.
    Case::new("diagram.layout", 1_000, diagram_layouts),
    Case::new("diagram.eventmodeling", 1_000, |_| {
        planning_layouts(&[
            include_str!("../../../ev-mermaid/tests/examples/eventmodeling-data.mmd"),
            include_str!("../../../ev-mermaid/tests/examples/eventmodeling-streams.mmd"),
        ])
    }),
    Case::new("diagram.gantt", 1_000, |_| {
        planning_layouts(&[
            include_str!("../../../ev-mermaid/tests/examples/gantt-project.mmd"),
            include_str!("../../../ev-mermaid/tests/examples/gantt-numeric.mmd"),
        ])
    }),
    Case::new("diagram.swimlane", 1_000, |_| {
        planning_layouts(&[
            include_str!("../../../ev-mermaid/tests/examples/swimlane-support.mmd"),
            include_str!("../../../ev-mermaid/tests/examples/swimlane-approval.mmd"),
        ])
    }),
    Case::new("diagram.large_flowchart", 60_000, |_| {
        large_layouts(&large_flowchart())
    }),
    Case::new("diagram.large_sequence", 60_000, |_| {
        large_layouts(&large_sequence())
    }),
    // a state diagram near the limits takes about 12 ms.
    Case::new("diagram.large_state", 60_000, |_| {
        large_layouts(&large_state())
    }),
    Case::new("diagram.large_er", 60_000, |_| large_layouts(&large_er())),
    Case::new("diagram.large_class", 60_000, |_| {
        large_layouts(&large_class())
    }),
    // a frame of diagrams laid out only finds their scenes.
    Case::new("diagram.scroll", 1_000, diagram_scroll),
    // a diagram's lines and shapes in a window's view, drawn once per
    // scale on a worker at 2x before it first shows them: each example,
    // then each large one (only its tiles in view).
    Case::new("diagram.raster", 8_333, diagram_rasters),
    Case::new("diagram.raster_large", 50_000, large_rasters),
    // refs: an answer with more refs than a server keeps streams like any
    // other, and finding what they name runs once per message.
    Case::new("refs.stream", 1_000, refs_stream),
    Case::new("refs.tips", 4_000, refs_tips),
    // 50 changed files with all of their diffs shown, about 9600 rows of
    // lines: a frame as the reader scrolls, and the rows laid out again
    // after a fold.
    Case::new("diff.scroll", 8_333, diff_scroll),
    Case::new("diff.relayout", 4_000, diff_relayout),
    // a child's status changes while the diffs show: the event and the
    // relayout it causes, which may change any spawn card.
    Case::new("delegation.update", 4_000, delegation_update),
    // the same on the long session, whose turns the change must not
    // walk again.
    Case::new("delegation.long", 4_000, delegation_long),
    // a comment card added to a diff line, or removed: the relayout,
    // which measures only that row again, and the frame after it.
    Case::new("comment.toggle", 8_333, comment_toggle),
    // a rename or a new description from the stream, on the long
    // session: the event, which measures no transcript row, and the
    // frame of the bar and the inspector after it.
    Case::new("session.rename", 8_333, session_rename),
    // the Changes view of a session and 3 subagents that changed 200
    // files: opening it, which builds the changeset, and a frame as the
    // reader moves through the files.
    Case::new("changes.open", 30_000, changes_open),
    Case::new("changes.step", 8_333, changes_step),
    // images: a frame as the reader scrolls 30 turns of screenshots,
    // drawn from thumbnails decoded once; and a frame that adds a chip
    // above the box, then one that removes it.
    Case::new("images.scroll", 8_333, images_scroll),
    Case::new("images.chip", 8_333, images_chip),
    // the same scroll through 30 browser screenshot calls, each expanded
    // to show its thumbnail.
    Case::new("images.tool_scroll", 8_333, images_tool_scroll),
    // a goal's audit arriving over the long session: the fold moves the
    // goal on, the turn's end shows Jev, and the goal line draws.
    Case::new("goal.audit", 8_333, goal_audit),
];

/// Copies of the recorded turns: 38001 events in 3000 turns, longer than
/// any real session, so that work growing faster than the log fails.
const REPEATS: usize = 1000;
/// The events timed one by one at the end of the session.
const TIMED: usize = 400;
/// Windows opened for a first-frame case, one sample each.
const FIRST_FRAMES: usize = 5;
/// Frames of a scrolling case, and how far each one scrolls.
const SCROLL_FRAMES: usize = 200;
const SCROLL_STEP: f32 = 90.;

thread_local! {
    static LONG_LOG: Rc<String> = Rc::new(long_log(REPEATS));
    static LONG: Rc<Vec<Event>> = Rc::new(parse_log(&LONG_LOG.with(Rc::clone)));
}

pub(crate) fn long() -> Rc<Vec<Event>> {
    LONG.with(Rc::clone)
}

/// Decodes the long session's log as a follow reads it from the server.
fn session_decode(_: &mut App) -> Vec<Sample> {
    let log: std::sync::Arc<[u8]> = LONG_LOG.with(Rc::clone).as_bytes().into();
    (0..5)
        .map(|_| {
            // read as a follow reads its response, through a chunk's buffer.
            let body =
                std::io::BufReader::with_capacity(64 << 10, std::io::Cursor::new(log.clone()));
            let start = Timer::start();
            let mut events = Vec::new();
            ev_client::read_events_pipelined(Box::new(body), &mut 0, |e| {
                events.push(e);
                std::ops::ControlFlow::Continue(())
            })
            .unwrap();
            let took = start.stop();
            black_box(events);
            took
        })
        .collect()
}

/// Reads the long session's log as a follow does and folds its replay
/// as each event arrives, moving what the fold takes, as a view's follow
/// does on open.
fn session_read_fold(_: &mut App) -> Vec<Sample> {
    read_and_fold(true)
}

/// As `session.read_fold`, but folds the replay once it is all read.
fn session_read_then_fold(_: &mut App) -> Vec<Sample> {
    read_and_fold(false)
}

fn read_and_fold(overlap: bool) -> Vec<Sample> {
    let log: std::sync::Arc<[u8]> = LONG_LOG.with(Rc::clone).as_bytes().into();
    (0..5)
        .map(|_| {
            let body =
                std::io::BufReader::with_capacity(64 << 10, std::io::Cursor::new(log.clone()));
            let start = Timer::start();
            let mut folder = super::following::Prefolder::default();
            let mut batch = Vec::new();
            ev_client::read_events_pipelined(Box::new(body), &mut 0, |e| {
                let message = Followed::Signal(e);
                batch.push(if overlap {
                    folder.push_owned(message)
                } else {
                    message
                });
                std::ops::ControlFlow::Continue(())
            })
            .unwrap();
            if !overlap {
                for message in &batch {
                    folder.push(message);
                }
            }
            let done = folder.finish();
            let took = start.stop();
            black_box((done, batch));
            took
        })
        .collect()
}

fn load(_: &mut App) -> Vec<Sample> {
    let events = long();
    (0..5)
        .map(|_| {
            let start = Timer::start();
            black_box(Transcript::from_events(events.iter()));
            start.stop()
        })
        .collect()
}

fn session_open(cx: &mut App) -> Vec<Sample> {
    let events = long();
    (0..5)
        .map(|_| {
            // the replay folds away from the drawing thread; this times
            // what applying it there costs.
            let folded = fold_as_read(replay(&events));
            let mut took = Sample::default();
            let view = cx.new(|cx| {
                let mut view = fed(cx);
                let start = Timer::start();
                view.apply_prefolded(folded, cx);
                took = start.stop();
                view
            });
            drop(view);
            took
        })
        .collect()
}

/// How many subagents of the long session's last turn run at once.
const LIVE_CHILDREN: usize = 24;

/// Times each of 120 frames the running subagents of a long session's
/// last turn send, in turn, as the parent follows them. A live session
/// opens every turn, so all of their rows are laid out.
fn subagent_live(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    view.update(cx, |view, cx| {
        let last = view.transcript.entries.len() - 1;
        let calls: Vec<(usize, usize)> = (0..LIVE_CHILDREN).map(|item| (last, item)).collect();
        for &call in &calls {
            let mut child = crate::subagent::Child::new("perf".into(), format!("child-{}", call.1));
            child.apply(replay(&long()[..40]));
            view.children.insert(call, child);
        }
        (0..120)
            .map(|i| {
                let call = calls[i % calls.len()];
                let status: Event = serde_json::from_value(json!({
                    "type": "status", "time": "2026-10-18T21:42:00Z",
                    "status": {"activity": format!("step {i}")}
                }))
                .unwrap();
                let start = Timer::start();
                view.child_changed(
                    call,
                    vec![Followed::Signal(Signal::Event(Box::new(status)))],
                    cx,
                );
                start.stop()
            })
            .collect()
    })
}

/// Folds a long child's first replay, which runs away from the drawing
/// thread when a parent opens it.
fn subagent_fold(_: &mut App) -> Vec<Sample> {
    let events = long();
    (0..5)
        .map(|_| {
            let mut child = crate::subagent::Child::new("perf".into(), "child".into());
            let batch = replay(&events);
            let mut fold = child.take_replay(batch.len()).unwrap();
            let start = Timer::start();
            black_box(fold.apply(batch));
            let took = start.stop();
            child.put_fold(fold);
            drop(child);
            took
        })
        .collect()
}

/// Folds the long session's replay as the background thread does when a
/// view opens it.
fn session_prefold(_: &mut App) -> Vec<Sample> {
    let events = long();
    (0..5)
        .map(|_| {
            let batch = replay_live(&events);
            let start = Timer::start();
            let folded = black_box(super::following::prefold(batch));
            let took = start.stop();
            drop(folded);
            took
        })
        .collect()
}

fn session_replayed(cx: &mut App) -> Vec<Sample> {
    let events = long();
    (0..5)
        .map(|_| {
            let folded = fold_as_read(replay_live(&events));
            let mut took = Sample::default();
            let view = cx.new(|cx| {
                let mut view = fed(cx);
                let start = Timer::start();
                view.apply_prefolded(folded, cx);
                took = start.stop();
                view
            });
            drop(view);
            took
        })
        .collect()
}

fn session_first_frame(cx: &mut App) -> Vec<Sample> {
    let events = long();
    bench::first_frames(cx, FIRST_FRAMES, |cx| {
        let batch = replay_live(&events);
        cx.new(|cx| {
            let mut view = fed(cx);
            view.apply_sync(batch, cx);
            view
        })
    })
}

/// A first replay folded as a view's follow folds it while reading it,
/// with the rest of its events that the view applies.
fn fold_as_read(batch: Vec<Followed>) -> super::following::Prefolded {
    let mut folder = super::following::Prefolder::default();
    let rest = batch
        .into_iter()
        .map(|message| folder.push_owned(message))
        .collect();
    let mut done = folder.finish();
    done.batch = rest;
    done
}

/// A replay as a follow delivers it on open: the log, then `live`.
fn replay_live(events: &[Event]) -> Vec<Followed> {
    let mut batch = replay(events);
    let seq = events.last().map_or(0, |e| e.seq) + 1;
    let live = json!({"type": "live", "seq": seq, "time": "2026-10-18T12:00:00Z", "live": {}});
    batch.push(Followed::Signal(Signal::Event(Box::new(
        serde_json::from_value(live).unwrap(),
    ))));
    batch
}

/// What following a session delivers for `events`.
fn replay(events: &[Event]) -> Vec<Followed> {
    std::iter::once(Followed::Signal(Signal::Connected))
        .chain(
            events
                .iter()
                .map(|e| Followed::Signal(Signal::Event(Box::new(e.clone())))),
        )
        .collect()
}

/// A session view on a feed that stays open while it lives, as a follow
/// does.
fn fed(cx: &mut gpui::Context<SessionView>) -> SessionView {
    let (tx, rx) = async_channel::unbounded();
    std::mem::forget(tx);
    SessionView::with_feed(
        "perf".into(),
        "perf".into(),
        bench::offline_client(),
        crate::subagent::Clients::default(),
        rx,
        cx,
    )
}

/// A session view fed `events`, as it shows once their replay arrived.
pub(crate) fn replayed_view(cx: &mut App, events: &[Event]) -> Entity<SessionView> {
    let batch = replay(events);
    cx.new(|cx| {
        let mut view = fed(cx);
        view.apply_sync(batch, cx);
        view
    })
}

/// A session view fed `events`, with every turn open, as a reader who
/// unfolds what they read.
pub(crate) fn session_view(cx: &mut App, events: &[Event]) -> Entity<SessionView> {
    opened_view(cx, replay(events))
}

/// A session view fed `events` and then `live`, with every turn open,
/// shown at the end as to a reader watching its running turn. Text
/// streamed into the turn then shows as in the app, as an answer in
/// full; without `live` it stays a preview that never grows on screen.
pub(crate) fn watching_view(cx: &mut App, events: &[Event]) -> Entity<SessionView> {
    let view = opened_view(cx, replay_live(events));
    view.update(cx, at_end);
    view
}

fn opened_view(cx: &mut App, batch: Vec<Followed>) -> Entity<SessionView> {
    cx.new(|cx| {
        let mut view = fed(cx);
        view.apply_sync(batch, cx);
        let turns = view.turn_entries();
        view.folds.open.extend(turns);
        view.relayout(true);
        view
    })
}

/// Start the offline cadence fixture at a stable end position, not its last question.
pub(crate) fn cadence_view(cx: &mut App, events: &[Event]) -> Entity<SessionView> {
    let view = session_view(cx, events);
    view.update(cx, at_end);
    view
}

/// Puts `view` at the end of its transcript, where a reader scrolls up
/// from. A replay without `live` opens at the top, where every upward
/// step is clamped and draws the same frame.
pub(crate) fn at_end(view: &mut SessionView, cx: &mut gpui::Context<SessionView>) {
    view.opening = super::listing::Opening::Applied;
    view.at_tail.set(false);
    view.list.scroll_to(gpui::ListOffset {
        item_ix: view.rows.len(),
        offset_in_item: px(0.),
    });
    view.panes.redraw_transcript(cx);
}

/// Steps a scroll case's transcript, failing when its last drawn frame
/// did not move: a list clamped at either end draws the same scene, and
/// the case would time a static redraw instead of scrolling.
#[derive(Default)]
pub(crate) struct Moving(Option<(usize, gpui::Pixels)>);

impl Moving {
    pub(crate) fn step(
        &mut self,
        view: &mut SessionView,
        by: gpui::Pixels,
        cx: &mut gpui::Context<SessionView>,
    ) {
        // layout writes a clamped top back, so this is what was drawn.
        let top = view.list.logical_scroll_top();
        let drawn = (top.item_ix, top.offset_in_item);
        if let Some(last) = self.0.replace(drawn) {
            assert_ne!(last, drawn, "a scroll case's transcript did not move");
        }
        view.scroll_transcript(by, cx);
    }
}

/// The step of frame `i` of a case that scrolls up from the end for
/// `frames` frames, then back down as far, and again.
fn sweep(i: usize, frames: usize) -> gpui::Pixels {
    if (i / frames).is_multiple_of(2) {
        px(-SCROLL_STEP)
    } else {
        px(SCROLL_STEP)
    }
}

fn open(cx: &mut App, events: &[Event]) -> WindowHandle<SessionView> {
    let view = session_view(cx, events);
    bench::window(cx, |_, _| view)
}

fn transcript_first_frame(cx: &mut App) -> Vec<Sample> {
    let events = long();
    bench::first_frames(cx, FIRST_FRAMES, |cx| session_view(cx, &events))
}

/// Frames as the reader scrolls up from the end of the long session.
fn transcript_scroll(cx: &mut App) -> Vec<Sample> {
    scroll_frames(cx, bench::draw)
}

/// Scrolls the long transcript a step a frame, drawing each with `frame`.
fn scroll_frames(
    cx: &mut App,
    frame: fn(&mut App, gpui::WindowHandle<SessionView>) -> Sample,
) -> Vec<Sample> {
    let view = session_view(cx, &long());
    view.update(cx, at_end);
    let window = bench::window(cx, |_, _| view);
    frame(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            window
                .update(cx, |view, _, cx| moving.step(view, px(-SCROLL_STEP), cx))
                .unwrap();
            frame(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The long transcript's last frame rendered again and again unchanged.
fn render_represent(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, &long());
    bench::render(cx, window);
    let frames = (0..SCROLL_FRAMES)
        .map(|_| bench::represent(cx, window))
        .collect();
    bench::close(cx, window);
    frames
}

/// Recent milestones in a long transcript exercise source lookup as well as layout.
fn inspector_milestones(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    view.update(cx, |view, _| {
        let mut milestones: Vec<_> = view
            .transcript
            .entries
            .iter()
            .rev()
            .filter_map(|entry| {
                let Entry::Turn(turn) = entry else {
                    return None;
                };
                turn.items.iter().find_map(|item| {
                    let Item::Assistant { seq, time, .. } = item else {
                        return None;
                    };
                    Some(ev_protocol::Milestone {
                        id: format!("fixture-{seq}"),
                        seq: *seq,
                        time: *time,
                        title: "Parser implementation and regression coverage complete".into(),
                        detail: "Validated the incremental behavior against recorded sessions."
                            .into(),
                    })
                })
            })
            .take(6)
            .collect();
        milestones.reverse();
        view.label = Some(ev_client::Label {
            timeline: milestones,
            ..Default::default()
        });
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            window.update(cx, |_, _, cx| cx.notify()).unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader scrolls the long session with a busy inspector.
fn inspector_scroll(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    view.update(cx, |view, _| {
        view.closed_sections.clear();
        let steps = (0..60)
            .map(|i| ev_protocol::Step {
                text: format!("Step {i}: change the parser and rerun the suite"),
                status: if i < 20 { "done" } else { "pending" }.into(),
            })
            .collect();
        view.transcript.state.plan = Some(ev_protocol::Plan {
            title: "Ship the parser".into(),
            goal: "A parser that streams".into(),
            steps,
        });
        view.summary.children = (0..60)
            .map(|i| (String::new(), format!("{i:032x}"), "idle".into()))
            .collect();
        let files = view.summary.files.len();
        view.summary.files.extend((files..200).map(|i| {
            (
                format!("/home/x/dev/project/src/module{i}/file.rs"),
                crate::summary::Touch::Edited,
            )
        }));
    });
    view.update(cx, at_end);
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            window
                .update(cx, |view, _, cx| moving.step(view, px(-SCROLL_STEP), cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader opens and folds the Skills section.
fn inspector_skills(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    view.update(cx, |view, _| {
        let cwd = view.transcript.state.session.cwd.clone();
        view.transcript.state.session.skills = (0..300)
            .map(|i| ev_protocol::Skill {
                name: format!("skill-{i}"),
                description: "Query the warehouse and summarize what changed".into(),
                path: if i < 100 {
                    format!("{cwd}/.claude/skills/skill-{i}/SKILL.md")
                } else {
                    format!("/home/x/.ev/skills/skill-{i}/SKILL.md")
                },
            })
            .collect();
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let frames = (0..60)
        .map(|_| {
            window
                .update(cx, |view, _, cx| view.toggle_section("Skills", cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Changed files of the diff session, each a diff of 8 hunks.
const DIFFS: usize = 50;

/// A session of `DIFFS` large diffs, every turn open and every diff
/// shown in full.
fn diff_view(cx: &mut App) -> Entity<SessionView> {
    let view = session_view(cx, &super::fixture::diff_session(DIFFS, 8));
    view.update(cx, |view, _| {
        let calls = diff_calls(view);
        // grouping must not turn diff benchmarks into collapsed-summary benchmarks.
        view.folds.runs.insert(Key::top(0, 1));
        view.folds.full.extend(calls);
        view.relayout(true);
        assert_eq!(
            view.rows
                .iter()
                .filter(|(row, _)| matches!(row, super::rows::Row::Diff(_)))
                .count(),
            DIFFS * 8 * 24,
            "every diff stays visible in the benchmark"
        );
    });
    view
}

/// Frames as the reader scrolls up through the diffs.
fn diff_scroll(cx: &mut App) -> Vec<Sample> {
    let view = diff_view(cx);
    view.update(cx, at_end);
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            window
                .update(cx, |view, _, cx| moving.step(view, px(-SCROLL_STEP), cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The session's answers.
fn answer_keys(view: &SessionView) -> Vec<Key> {
    let mut answers = Vec::new();
    for (entry, e) in view.transcript.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, i) in turn.items.iter().enumerate() {
            if matches!(i, Item::Assistant { .. }) {
                answers.push(Key::top(entry, item));
            }
        }
    }
    answers
}

/// The session's calls that show diffs.
fn diff_calls(view: &SessionView) -> Vec<Key> {
    let mut calls = Vec::new();
    for (entry, e) in view.transcript.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, i) in turn.items.iter().enumerate() {
            if let Item::Tool(tool) = i
                && tools::has_diff(&tool.call, tool.result.as_ref())
            {
                calls.push(Key::top(entry, item));
            }
        }
    }
    calls
}

/// The rows of the diff session laid out again after a diff folds or
/// opens, as each event does.
fn diff_relayout(cx: &mut App) -> Vec<Sample> {
    let view = diff_view(cx);
    view.update(cx, |view, _| {
        let calls = diff_calls(view);
        (0..120)
            .map(|i| {
                super::flip(&mut view.folds.calls, calls[i % calls.len()]);
                let start = Timer::start();
                view.relayout(false);
                start.stop()
            })
            .collect()
    })
}

/// Status changes of a child of the diff session, each applied as the
/// stream delivers it.
fn delegation_update(cx: &mut App) -> Vec<Sample> {
    let view = diff_view(cx);
    delegation_changes(cx, &view)
}

fn delegation_long(cx: &mut App) -> Vec<Sample> {
    let view = replayed_view(cx, &long());
    delegation_changes(cx, &view)
}

/// Times each of 120 status changes of a child that `view` starts.
fn delegation_changes(cx: &mut App, view: &Entity<SessionView>) -> Vec<Sample> {
    view.update(cx, |view, cx| {
        let parent = view.transcript.state.session.id.clone();
        let mut seq = view.transcript.state.last_seq;
        let mut change = |action: &str, status: &str| {
            seq += 1;
            let e: Event = serde_json::from_value(json!({
                "seq": seq, "time": "2026-10-18T21:42:00Z", "type": "delegation",
                "delegation": {"action": action, "child": ev_protocol::child_id(&parent, "spawn"),
                    "call": "spawn", "task": "Look", "cwd": "/w",
                    "permissions": "full-access", "status": status}
            }))
            .unwrap();
            vec![Followed::Signal(Signal::Event(Box::new(e)))]
        };
        view.apply_sync(change("start", "starting"), cx);
        assert_eq!(
            view.transcript.state.delegations.len(),
            1,
            "the child starts"
        );
        (0..120)
            .map(|i| {
                let batch = change("update", if i % 2 == 0 { "running" } else { "unreachable" });
                let start = Timer::start();
                view.apply_sync(batch, cx);
                start.stop()
            })
            .collect()
    })
}

/// Frames that add a comment card to a line of the first diff, then
/// remove it.
fn comment_toggle(cx: &mut App) -> Vec<Sample> {
    let view = diff_view(cx);
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let frames = (0..120)
        .map(|_| {
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.toggle_draft("diff:c0:5-5");
                    view.relayout(false);
                    cx.notify();
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn session_rename(cx: &mut App) -> Vec<Sample> {
    let events = long();
    let last = events.last().map_or(0, |e| e.seq);
    let window = open(cx, &events);
    bench::draw(cx, window);
    let frames = (0..120_u64)
        .map(|i| {
            let field = if i % 2 == 0 { "title" } else { "description" };
            let e = serde_json::from_value(json!({
                "seq": last + 1 + i, "time": "2026-10-19T10:00:00Z", "type": "meta",
                "meta": {field: format!("Renamed {i}"), "client": "perf"},
            }))
            .expect("a meta event");
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(e)))], cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Files each of the session and its 3 children change.
const CHANGED: usize = 50;

/// A window of a session whose 3 children each change their own files,
/// with the Changes view open on its steps.
fn changes_window(cx: &mut App) -> WindowHandle<SessionView> {
    let view = session_view(cx, &super::fixture::diff_session_in(CHANGED, 2, "root"));
    view.update(cx, |view, _| {
        for kid in 0..3 {
            let mut child = Child::new("perf".into(), format!("kid{kid}"));
            let dir = format!("kid{kid}");
            child.transcript =
                Transcript::from_events(&super::fixture::diff_session_in(CHANGED, 2, &dir));
            view.children.insert((0, 1000 + kid), child);
        }
        view.changing.open = true;
        view.changing.steps = true;
    });
    bench::window(cx, |_, _| view)
}

/// Frames that open the Changes view, each building the changeset.
fn changes_open(cx: &mut App) -> Vec<Sample> {
    let window = changes_window(cx);
    let frames = (0..FIRST_FRAMES)
        .map(|_| {
            let start = Timer::start();
            window
                .update(cx, |view, _, _| {
                    view.changing.forget();
                    view.relayout_pane();
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader moves down the files and back up.
fn changes_step(cx: &mut App) -> Vec<Sample> {
    let window = changes_window(cx);
    bench::draw(cx, window);
    let frames = (0..120)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.pick_file(None, if i < 60 { 1 } else { -1 }, cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The bytes a frame of streamed text adds; the server coalesces frames
/// every 40 ms, so a fast model sends a few dozen bytes each.
pub(crate) const STREAM_BYTES: usize = 48;

/// The long session with a turn that has just started, waiting for its
/// answer to stream, and the turn's id and time.
pub(crate) fn streaming_session(
    repeats: usize,
) -> (
    Vec<Event>,
    &'static str,
    chrono::DateTime<chrono::FixedOffset>,
) {
    let mut events = long_session(repeats);
    let turn = "perf-stream";
    let last = events.last().map(|e| e.time).unwrap();
    for (kind, body) in [
        (
            "input",
            json!({"input": {"id": "perf-input", "text": "Explain it", "mode": "queue"}}),
        ),
        ("turn.start", json!({"turn_start": {"id": turn}})),
        (
            "message",
            json!({"message": {"role": "user", "text": "Explain it", "input": "perf-input"}}),
        ),
    ] {
        let mut v = body;
        v["seq"] = (events.len() as u64 + 1).into();
        v["time"] = last.to_rfc3339().into();
        v["type"] = kind.into();
        events.push(serde_json::from_value(v).unwrap());
    }
    (events, turn, last)
}

/// Ordinary activity changes after a real replay, with history open by
/// default or folded by the reader. Decoding, wakeup and GPU work are
/// not timed; each sample applies one status and draws its frame.
fn status_frames(cx: &mut App, folded: bool) -> Vec<Sample> {
    let (events, _, last) = streaming_session(REPEATS);
    let view = cx.new(|cx| {
        let mut view = fed(cx);
        view.apply_sync(replay_live(&events), cx);
        assert!(view.replayed);
        assert!(matches!(view.connection, super::Connection::Live));
        assert_eq!(view.folds.open.len(), REPEATS * 3 + 1);
        if folded {
            view.folds.open.clear();
            view.folds.open.insert(view.transcript.entries.len() - 1);
            view.relayout(true);
        }
        view
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            let frame: Event = serde_json::from_value(json!({
                "time": last.to_rfc3339(),
                "type": "status",
                "status": {"activity": if i % 2 == 0 { "thinking" } else { "working" }},
            }))
            .unwrap();
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(frame)))], cx);
                })
                .unwrap();
            let applied = start.stop();
            applied + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames of an answer that streams into a running turn at the end of a
/// session: each applies a text frame, then draws.
fn session_stream(cx: &mut App) -> Vec<Sample> {
    stream_frames(cx, bench::draw)
}

/// Streams a long answer into the running turn, a frame a delta, drawing
/// each with `frame`.
fn stream_frames(
    cx: &mut App,
    frame: fn(&mut App, gpui::WindowHandle<SessionView>) -> Sample,
) -> Vec<Sample> {
    let (events, turn, last) = streaming_session(20);
    let view = watching_view(cx, &events);
    let window = bench::window(cx, |_, _| view);
    frame(cx, window);
    let answer = long_answer(30);
    let mut offset = 0;
    let mut frames = Vec::new();
    while offset < answer.len() {
        let mut end = (offset + STREAM_BYTES).min(answer.len());
        while !answer.is_char_boundary(end) {
            end += 1;
        }
        let event: Event = serde_json::from_value(json!({
            "time": last.to_rfc3339(),
            "type": "text",
            "text": {"turn": turn, "offset": offset, "delta": &answer[offset..end]},
        }))
        .unwrap();
        offset = end;
        let start = Timer::start();
        window
            .update(cx, |view, _, cx| {
                view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(event)))], cx);
                at_end(view, cx);
            })
            .unwrap();
        let drawn = frame(cx, window);
        let mut sample = start.stop();
        sample.gpu = drawn.gpu;
        assert!(
            shows_stream(window.read(cx).unwrap()),
            "sample {}: the new text is out of view",
            frames.len()
        );
        frames.push(sample);
    }
    bench::close(cx, window);
    frames
}

/// Whether `view` draws its streamed answer in full with its newest text
/// on screen: a preview, or an answer whose end is out of view, would
/// not change as it streams.
fn shows_stream(view: &SessionView) -> bool {
    let viewport = view.list.viewport_bounds();
    let shown = view
        .rows
        .len()
        .checked_sub(1)
        .and_then(|ix| view.list.bounds_for_item(ix));
    view.folds.latest.is_some()
        && shown.is_some_and(|row| {
            row.bottom() > viewport.top() && row.bottom() <= viewport.bottom() + px(0.5)
        })
}

/// Ticks of the elapsed clock of a compaction that retries in the
/// running turn at the end of the long session.
fn session_compacting(cx: &mut App) -> Vec<Sample> {
    let (events, turn, last) = streaming_session(20);
    let window = open(cx, &events);
    let status: Event = serde_json::from_value(json!({
        "time": last.to_rfc3339(),
        "type": "status",
        "status": {"activity": "compacting", "compaction": {
            "turn": turn, "started": last.to_rfc3339(), "attempt": 2,
            "phase": "retrying", "error": "provider unavailable",
        }},
    }))
    .unwrap();
    window
        .update(cx, |view, _, cx| {
            view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(status)))], cx);
        })
        .unwrap();
    bench::draw(cx, window);
    let clock = window
        .read_with(cx, |view, _| view.compaction_clock.clone())
        .unwrap()
        .expect("a compaction clock");
    let frames = (0..60)
        .map(|_| {
            let start = Timer::start();
            clock.update(cx, |_, cx| cx.notify());
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The frame in which a streamed answer of some 20 KB lands as its
/// message, which lays the whole answer out once: the streamed rows
/// measured only the blocks in view.
fn session_settle(cx: &mut App) -> Vec<Sample> {
    settles(cx, &long_answer(30), SETTLES)
        .into_iter()
        .map(|frames| frames[0])
        .collect()
}

/// Every frame from the one in which `answer` lands until its column
/// stops asking for frames, in `windows` windows.
fn settle_frames(cx: &mut App, answer: &str, windows: usize) -> Vec<Sample> {
    settles(cx, answer, windows).concat()
}

/// For each of `windows` windows: `answer` streams into the running turn
/// of the long session, then lands as its message; the frames from the
/// one that applies the message until no column asks for another.
fn settles(cx: &mut App, answer: &str, windows: usize) -> Vec<Vec<Sample>> {
    let (events, turn, last) = streaming_session(20);
    let event = |body: serde_json::Value| -> Event {
        let mut v = body;
        v["time"] = last.to_rfc3339().into();
        serde_json::from_value(v).unwrap()
    };
    (0..windows)
        .map(|_| {
            let view = watching_view(cx, &events);
            let window = bench::window(cx, |_, _| view);
            bench::draw(cx, window);
            for (at, chunk) in answer.as_bytes().chunks(4096).enumerate() {
                let offset = at * 4096;
                let delta = String::from_utf8_lossy(chunk).into_owned();
                let frame = event(json!({
                    "type": "text",
                    "text": {"turn": turn, "offset": offset, "delta": delta},
                }));
                window
                    .update(cx, |view, _, cx| {
                        view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(frame)))], cx);
                    })
                    .unwrap();
                bench::draw(cx, window);
            }
            crate::markdown::column::asked();
            let landed = event(json!({
                "seq": events.len() as u64 + 1,
                "type": "message",
                "message": {"role": "assistant", "text": answer},
            }));
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(landed)))], cx);
                })
                .unwrap();
            bench::draw(cx, window);
            let mut frames = vec![start.stop()];
            frames.extend(asked_frames(cx, window));
            bench::close(cx, window);
            frames
        })
        .collect()
}

/// The frames that answer columns ask for, as GPUI would draw them: each
/// notifies the transcript's pane, until a frame asks for no more.
fn asked_frames(cx: &mut App, window: WindowHandle<SessionView>) -> Vec<Sample> {
    let mut frames = Vec::new();
    while crate::markdown::column::asked() && frames.len() < MAX_ASKED {
        let start = Timer::start();
        window
            .update(cx, |view, _, cx| view.panes.redraw_transcript(cx))
            .unwrap();
        frames.push(start.stop() + bench::draw(cx, window));
    }
    frames
}

/// A bound on the frames a settle may ask for, should a column never
/// stop asking.
const MAX_ASKED: usize = 600;

/// The first frame of a few windows on a session whose answer is 300 KB.
fn session_open_300k(cx: &mut App) -> Vec<Sample> {
    let events = big_session();
    bench::first_frames(cx, FIRST_FRAMES, |cx| session_view(cx, &events))
}

/// A session of one turn whose answer is 300 KB.
pub(crate) fn big_session() -> Vec<Event> {
    super::fixture::answer_session(1, &big_answer(300 * 1024))
}

/// Windows of `session.settle_300k`, each slow to stream into.
const BIG_SETTLES: usize = 4;

/// Words of the answers a fake model writes.
const WORDS: &[&str] = &[
    "the",
    "quick",
    "brown",
    "fox",
    "jumps",
    "over",
    "the",
    "lazy",
    "dog",
    "while",
    "`code`",
    "and",
    "**bold**",
    "text",
    "stream",
    "into",
    "the",
    "transcript",
    "as",
    "a",
    "long",
    "markdown",
    "answer",
    "with",
    "lists",
    "and",
    "paragraphs",
];

/// A block of about `size` bytes as a model streams it for 30 s: short
/// phrases run into long paragraphs, with a short list after every 40.
fn streamed_block(size: usize) -> String {
    let mut text = String::new();
    let mut i = 0;
    while text.len() < size {
        for k in 0..6 {
            text.push_str(WORDS[(i + k) % WORDS.len()]);
            text.push(' ');
        }
        if i % 40 == 39 {
            text.push_str("\n\n- a list item with `inline code`\n- another item\n\n");
        }
        i += 1;
    }
    text
}

/// An answer of about `size` bytes: sections of prose with short lists,
/// 30-line code blocks, 25-row tables, and up to 4 diagrams.
fn big_answer(size: usize) -> String {
    let mut answer = String::new();
    let mut i = 0;
    while answer.len() < size {
        match i % 12 {
            0 => {
                let _ = write!(answer, "## Section {i}\n\n");
            }
            3 => {
                answer.push_str("```rust\n");
                for j in 0..30 {
                    let _ = writeln!(
                        answer,
                        "fn step_{i}_{j}(x: u64) -> u64 {{ x.wrapping_mul({}) ^ 0x{i:x} }}",
                        j + 3
                    );
                }
                answer.push_str("```\n\n");
            }
            6 => {
                answer.push_str("| name | size | status | note |\n|---|---:|---|---|\n");
                for j in 0..25 {
                    let _ = writeln!(
                        answer,
                        "| row{j} | {} | ok | `cell {i}.{j}` with text |",
                        j * 37
                    );
                }
                answer.push('\n');
            }
            9 if i < 40 => {
                answer.push_str("```mermaid\nflowchart TD\n");
                for j in 0..12 {
                    let _ = writeln!(answer, "  A{j}[step {j}] --> A{}[step {}]", j + 1, j + 1);
                }
                answer.push_str("```\n\n");
            }
            _ => {
                for m in 0..80 {
                    if m > 0 {
                        answer.push(' ');
                    }
                    answer.push_str(WORDS[(i + m) % WORDS.len()]);
                }
                answer.push_str("\n\n- item `a`\n- item **b**\n\n");
            }
        }
        i += 1;
    }
    answer
}

/// Answers that land in `session.settle`, each in a window of its own.
const SETTLES: usize = 12;

fn open_timeline(cx: &mut App, events: &[Event]) -> WindowHandle<SessionView> {
    let window = open(cx, events);
    window
        .update(cx, |view, _, cx| view.toggle_timeline(cx))
        .unwrap();
    window
}

/// The frames that open the timeline on the long session, from the one
/// that shows it to the one that has laid out every turn: the window
/// shows the transcript first.
fn timeline_first_frame(cx: &mut App) -> Vec<Sample> {
    timeline_opens(cx).concat()
}

/// The time from the toggle until the timeline of the long session has
/// laid out every turn, over its frames.
fn timeline_open(cx: &mut App) -> Vec<Sample> {
    timeline_opens(cx)
        .iter()
        .map(|frames| frames.iter().sum())
        .collect()
}

/// The frames of each of a few opens of the long session's timeline.
fn timeline_opens(cx: &mut App) -> Vec<Vec<Sample>> {
    let events = long();
    (0..FIRST_FRAMES)
        .map(|_| {
            let window = open(cx, &events);
            bench::draw(cx, window);
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| view.toggle_timeline(cx))
                .unwrap();
            bench::draw(cx, window);
            let mut frames = vec![start.stop()];
            while laying_out(cx, window) {
                // what the frame that asked for the next one notifies.
                window
                    .update(cx, |view, _, cx| {
                        let pane = view.timeline_frame();
                        let app: &mut App = cx;
                        app.notify(pane);
                    })
                    .unwrap();
                frames.push(bench::draw(cx, window));
            }
            bench::close(cx, window);
            frames
        })
        .collect()
}

/// Whether the timeline still has turns to lay out.
fn laying_out(cx: &mut App, window: WindowHandle<SessionView>) -> bool {
    window
        .update(cx, |view, _, _| view.strip.laying_out())
        .unwrap()
}

/// Frames of the long session's last events arriving one by one with
/// the timeline open, which lays out the chart again after each.
fn timeline_live(cx: &mut App) -> Vec<Sample> {
    let events = long();
    let split = events.len() - TIMED / 4;
    let window = open_timeline(cx, &events[..split]);
    bench::draw(cx, window);
    while laying_out(cx, window) {
        bench::draw(cx, window);
    }
    let frames = events[split..]
        .iter()
        .map(|e| {
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(
                        vec![Followed::Signal(Signal::Event(Box::new(e.clone())))],
                        cx,
                    );
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The bytes a text frame adds to the parsed Markdown: a model writes
/// about 100 tokens a second, and the server sends a frame every 40 ms.
const FRAME_BYTES: usize = 16;

/// Times the growing parse of each prefix of a long answer that a text
/// frame ends.
fn stream_markdown(sections: usize) -> Vec<Sample> {
    let answer = long_answer(sections);
    let mut growing = crate::markdown::Growing::default();
    let mut times = Vec::new();
    let mut end = 0;
    while end < answer.len() {
        end = (end + FRAME_BYTES).min(answer.len());
        while !answer.is_char_boundary(end) {
            end += 1;
        }
        let start = Timer::start();
        growing.update(&answer[..end]);
        black_box(growing.parts());
        times.push(start.stop());
    }
    times
}

/// Parsing and laying out a long table, which a message does once: one
/// sample per 20 parses of a 6x40 table.
fn table_layout(_: &mut App) -> Vec<Sample> {
    let answer = table_answer(40);
    (0..5)
        .map(|_| {
            let start = Timer::start();
            for _ in 0..20 {
                let blocks = crate::markdown::parse(&answer);
                black_box(table_columns(&blocks));
            }
            start.stop() / 20
        })
        .collect()
}

/// A table streamed frame by frame: finished rows are not measured
/// again.
fn table_stream(_: &mut App) -> Vec<Sample> {
    let answer = table_answer(40);
    let mut growing = crate::markdown::Growing::default();
    let mut times = Vec::new();
    let mut end = 0;
    while end < answer.len() {
        end = (end + FRAME_BYTES).min(answer.len());
        while !answer.is_char_boundary(end) {
            end += 1;
        }
        let start = Timer::start();
        growing.update(&answer[..end]);
        for part in growing.parts() {
            black_box(table_columns(part));
        }
        times.push(start.stop());
    }
    times
}

/// The column widths of each table in `blocks`, as a frame draws them.
fn table_columns(blocks: &[crate::markdown::Block]) -> Vec<Vec<f32>> {
    blocks
        .iter()
        .filter_map(|block| match block {
            crate::markdown::Block::Table {
                head, rows, widths, ..
            } => Some(widths.columns(head, rows)),
            _ => None,
        })
        .collect()
}

/// A paragraph and a table of six columns and `rows` rows, with code,
/// bold, links, and numbers in its cells.
fn table_answer(rows: usize) -> String {
    let mut answer = String::from(
        "The runs compare as follows.\n\n\
         | Machine | Command | Runs | p50 | Cost | Note |\n\
         |---|---|---:|---:|---:|---|\n",
    );
    for i in 0..rows {
        let _ = writeln!(
            answer,
            "| `xps-{i}` | `go test ./internal/...` | {} | {}.{} ms | ${},{:03} | **ok**, see [log](https://example.com/{i}) |",
            i * 7,
            i % 13,
            i % 10,
            i % 4,
            i * 37 % 1000
        );
    }
    answer.push_str("\nThe slowest runs were on the smallest machine.\n");
    answer
}

/// An answer of `sections` parts with headings, lists, code, and prose,
/// about 650 bytes each.
pub(crate) fn long_answer(sections: usize) -> String {
    (0..sections).fold(String::new(), |mut answer, i| {
        let _ = write!(
            answer,
            "## Part {i}\n\nThe server sends **coalesced** frames, and the viewer keeps the \
                 blocks that cannot change. It parses only the `tail` of the answer, so a long \
                 answer costs no more per frame than a short one.\n\n\
                 1. First, the frame arrives with an *offset*.\n\
                 2. Then the text grows and the row is measured again.\n\
                 3. Last, the message replaces the row in place.\n\n\
                 - a bullet with [a link](https://example.com)\n\
                 - another bullet\n  - nested under it\n\n\
                 ```rust\nfn frame(offset: usize) -> usize {{\n    offset + {i}\n}}\n```\n\n\
                 > A quote that spans\n> two lines.\n\n\
                 A closing paragraph that is long enough to wrap over more than one line in \
                 the transcript column of the window, as answers do.\n\n"
        );
        answer
    })
}

/// An answer as large as a long one gets: sections of prose, lists and
/// short code, a 30-row table, a 300-line code block, and long
/// paragraphs.
fn large_answer() -> String {
    let mut answer = long_answer(8);
    answer.push_str(&table_answer(30));
    answer.push_str("\n```rust\n");
    for i in 0..300 {
        let _ = writeln!(
            answer,
            "    let value_{i} = compute(value, {i}); // step {i}"
        );
    }
    answer.push_str("```\n\n");
    for i in 0..20 {
        let _ = write!(
            answer,
            "Paragraph {i} says what the change does and why, with `code`, **bold** \
             words, and a [link](https://example.com/{i}), long enough to wrap over \
             three or four lines of the transcript column, as long answers do.\n\n"
        );
    }
    answer
}

/// Frames as the reader scrolls up through 4 large answers from the end,
/// then back.
fn markdown_scroll(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &super::fixture::answer_session(4, &large_answer()));
    view.update(cx, |view, cx| {
        // previews of the earlier answers would leave little to scroll.
        let answers = answer_keys(view);
        view.folds.full.extend(answers);
        view.relayout(true);
        at_end(view, cx);
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            let step = sweep(i, SCROLL_FRAMES / 2);
            window
                .update(cx, |view, _, cx| moving.step(view, step, cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// A session of 4 large answers: prose, lists, quotes, tables, and long
/// code blocks.
pub(crate) fn answers() -> Vec<Event> {
    super::fixture::answer_session(4, &large_answer())
}

impl SessionView {
    /// Types `key` into the box, as a key press does.
    pub(crate) fn type_key(&mut self, key: &str, window: &mut gpui::Window, cx: &mut App) {
        use gpui::EntityInputHandler as _;
        self.editor.update(cx, |editor, cx| {
            editor.replace_text_in_range(None, key, window, cx);
        });
    }
}

/// Frames that each follow a key typed into the box, below 4 large
/// answers, as the reader replies to what they read.
fn composer_type(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, &answers());
    bench::draw(cx, window);
    let frames = (0..120)
        .map(|i| {
            let key = if i % 12 == 11 { " " } else { "x" };
            let start = Timer::start();
            window
                .update(cx, |view, window, cx| view.type_key(key, window, cx))
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Typing with the model menu open: three providers, one with 40
/// models, as a router catalog lists them.
fn composer_model_menu(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, &answers());
    window
        .update(cx, |view, _, cx| {
            view.models.providers = [("codex", 2), ("claude", 4), ("ai-model-router", 40)]
                .into_iter()
                .map(|(name, count)| ev_client::Provider {
                    name: name.into(),
                    models: (0..count).map(|i| format!("{name}/model-{i:02}")).collect(),
                    ..Default::default()
                })
                .collect();
            view.open_picker(Some(crate::composer::Picker::Model), cx);
        })
        .unwrap();
    bench::draw(cx, window);
    let frames = (0..120)
        .map(|i| {
            let key = if i % 12 == 11 { " " } else { "x" };
            let start = Timer::start();
            window
                .update(cx, |view, window, cx| view.type_key(key, window, cx))
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that each follow a dictation preview one word longer, below 4
/// large answers, as the helper sends them while the reader speaks.
fn dictation_preview(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, &answers());
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    let updates = window
        .update(cx, super::SessionView::bench_dictation)
        .unwrap();
    bench::draw(cx, window);
    let mut said = String::new();
    let frames = (0..120)
        .map(|i| {
            if i % 40 == 0 {
                said.clear();
            }
            said.push_str(" word");
            updates.lock().unwrap().preview = Some(said.clone());
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| view.bench_dictation_woke(cx))
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// What the reader has open while events arrive.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    /// Following along: each turn opens as it starts and stays open, as
    /// in `apply` once live.
    Live,
    /// Every turn open.
    Open,
    /// Following along with the timeline open, whose flame layout the
    /// next frame builds again after each event.
    Timeline,
}

/// Replays the session and times the work of `SessionView::apply` for
/// each of its last events: the fold, the children it follows, rows and
/// their shapes, the splice of the rows that changed, and the summary.
/// With the timeline open, it adds the flame layout.
fn updates(mode: Mode) -> Vec<Sample> {
    let events = long();
    let split = events.len() - TIMED;
    let mut t = Transcript::from_events(&events[..split]);
    let mut folds = Folds::default();
    if mode == Mode::Open {
        folds.open.extend(
            t.entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Entry::Turn(_)))
                .map(|(i, _)| i),
        );
    }
    let children = HashMap::new();
    // the cards of calls are built once, as the view keeps them.
    let views = ToolCache::default();
    let mut shown = layout(&t, &folds, &children, &views);
    let mut memo = flame::Memo::default();
    let mut summary_memo = summary::Memo::default();
    if mode == Mode::Timeline {
        // the timeline opened before these events: its first build lays
        // out every finished turn, which timeline.first_frame times.
        let now = chrono::Utc::now().fixed_offset();
        let model = flame::build_with(&t, &flame::Children::new(), now, &mut memo, false);
        memo.recycle(Rc::new(model));
    }
    let mut times = Vec::with_capacity(TIMED);
    for e in &events[split..] {
        let start = Timer::start();
        t.push(e);
        let pushed = start.stop();
        if e.kind == TYPE_TURN_START {
            folds.open.insert(t.entries.len() - 1);
        }
        let start = Timer::start();
        let timeline = mode == Mode::Timeline;
        black_box(wanted_children(&t, &folds, true, timeline, false));
        let rows = layout(&t, &folds, &children, &views);
        black_box(changed(&shown, &rows));
        shown = rows;
        let now = chrono::Utc::now().fixed_offset();
        black_box(summary::summarize_with(&t, now, &mut summary_memo));
        if timeline {
            // the view hands each model back once the next event drops it.
            let model = flame::build_with(&t, &flame::Children::new(), now, &mut memo, false);
            memo.recycle(Rc::new(black_box(model)));
        }
        times.push(pushed + start.stop());
    }
    times
}

/// Laying out a diagram happens once per source, on the frame that first
/// draws it, so it must fit in that frame: one sample per example, the
/// best of 20 layouts. Text is measured at a fixed advance here.
fn diagram_layouts(_: &mut App) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    example_diagrams()
        .iter()
        .map(|(_, source)| {
            let diagram = ev_mermaid::parse(source).unwrap();
            best_of(20, || {
                black_box(diagram.layout(&measure));
            })
        })
        .collect()
}

/// Scheduling and lane construction happen in parsing, so these samples
/// include parsing and layout for the new families; their lines and shapes
/// are drawn on a worker (`diagram.raster`).
fn planning_layouts(sources: &[&str]) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    sources
        .iter()
        .flat_map(|source| {
            (0..20).map(|_| {
                let start = Timer::start();
                black_box(ev_mermaid::render(source, &measure).expect("example renders"));
                start.stop()
            })
        })
        .collect()
}

/// The worker's drawing of each example diagram's layers, the best of 5.
fn diagram_rasters(_: &mut App) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    example_diagrams()
        .iter()
        .map(|(_, source)| {
            let scene = ev_mermaid::render(source, &measure).unwrap();
            best_of(5, || {
                black_box(crate::diagram::rasterize(&scene, 1., bench::WINDOW));
            })
        })
        .collect()
}

/// The same for the diagrams near the input limits.
fn large_rasters(_: &mut App) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    [
        large_flowchart(),
        large_sequence(),
        large_state(),
        large_er(),
        large_class(),
    ]
    .iter()
    .map(|source| {
        let scene = ev_mermaid::render(source, &measure).unwrap();
        best_of(1, || {
            black_box(crate::diagram::rasterize(&scene, 1., bench::WINDOW));
        })
    })
    .collect()
}

/// Laying out a diagram near the input limits, three times.
fn large_layouts(source: &str) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    let diagram = ev_mermaid::parse(source).unwrap();
    (0..3)
        .map(|_| {
            best_of(1, || {
                black_box(diagram.layout(&measure));
            })
        })
        .collect()
}

/// Scrolls through an answer with every example diagram: each frame
/// draws the two or three on screen. The first frame that shows one lays
/// it out; after that no frame lays anything out, and a frame finds the
/// scenes it paints (their lines and shapes are images made once, on a
/// worker).
fn diagram_scroll(_: &mut App) -> Vec<Sample> {
    let measure = ev_mermaid::FixedWidth(0.56);
    let answer = example_diagrams()
        .iter()
        .fold(String::new(), |mut answer, (name, source)| {
            let source = source.trim_end();
            let _ = write!(
                answer,
                "The {name} diagram:\n\n```mermaid\n{source}\n```\n\n"
            );
            answer
        });
    let blocks = crate::markdown::parse(&answer);
    let sources: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            crate::markdown::Block::Diagram {
                source,
                problem: None,
                ..
            } => Some(source.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        sources.len(),
        example_diagrams().len(),
        "every example draws"
    );
    let before = crate::diagram::layouts();
    let mut times = Vec::new();
    // down and back up, three diagrams in view, a frame per step.
    for pass in 0..6 {
        for step in 0..sources.len() * 4 {
            let first = (step / 4).min(sources.len() - 1);
            let start = Timer::start();
            for source in sources.iter().skip(first).take(3) {
                black_box(crate::diagram::scene_of(source, &measure).unwrap());
            }
            if pass > 0 {
                times.push(start.stop());
            }
        }
    }
    let laid_out = crate::diagram::layouts() - before;
    // a run after the first finds every diagram laid out already.
    assert!(laid_out <= sources.len(), "each diagram is laid out once");
    times
}

fn best_of(runs: usize, mut f: impl FnMut()) -> Sample {
    (0..runs)
        .map(|_| {
            let start = Timer::start();
            f();
            start.stop()
        })
        .min_by_key(|s| s.took)
        .unwrap()
}

/// The diagrams of edson's examples, and the two that Pele's site uses
/// to show off groups.
fn example_diagrams() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for kind in ["flowchart", "sequence"] {
        let dir = format!(
            "{}/../ev-mermaid/tests/edson/{kind}",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "mmd"))
            .collect();
        paths.sort();
        for path in paths {
            let name = format!("{kind}/{}", path.file_stem().unwrap().to_string_lossy());
            out.push((name, std::fs::read_to_string(path).unwrap()));
        }
    }
    let states = format!(
        "{}/../ev-mermaid/tests/pele/state.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let states: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(states).unwrap()).unwrap();
    for (i, case) in states.iter().enumerate() {
        out.push((
            format!("state/{i:02}"),
            case["source"].as_str().unwrap().to_string(),
        ));
    }
    let classes = format!(
        "{}/../ev-mermaid/tests/pele/class.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let classes: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(classes).unwrap()).unwrap();
    for (i, case) in classes.iter().enumerate() {
        out.push((
            format!("class/{i:02}"),
            case["source"].as_str().unwrap().to_string(),
        ));
    }
    let ers = format!(
        "{}/../ev-mermaid/tests/pele/er.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let ers: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(ers).unwrap()).unwrap();
    for (i, case) in ers.iter().enumerate() {
        out.push((
            format!("er/{i:02}"),
            case["source"].as_str().unwrap().to_string(),
        ));
    }
    out.push((
        "pele/subgraphs".into(),
        "flowchart LR\n  outside --> subgraph1\n  outside --> top2\n  subgraph subgraph1\n    top1[top] --> bottom1[bottom]\n  end\n  subgraph subgraph2\n    top2[top] --> bottom2[bottom]\n  end\n".into(),
    ));
    out.push((
        "pele/services".into(),
        "flowchart LR\n  subgraph Client\n    web[Web app] --> cache[(Local cache)]\n  end\n  subgraph Services\n    api[API gateway] --> orders[Order service]\n    api --> auth[Auth service]\n  end\n  subgraph Storage\n    db[(Orders DB)]\n  end\n  web --> api\n  orders --> db\n  auth -. token .-> web\n".into(),
    ));
    out
}

/// A flowchart near the limits: 500 nodes in 20 subgraphs and 1000
/// edges, a tenth of them labeled.
fn large_flowchart() -> String {
    let mut state = 7u64;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let mut s = String::from("flowchart TD\n");
    for g in 0..20 {
        let _ = writeln!(s, "  subgraph g{g} [Group {g}]");
        for n in 0..20 {
            let _ = writeln!(s, "    n{}[Node {}]", g * 20 + n, g * 20 + n);
        }
        s.push_str("  end\n");
    }
    for n in 400..500 {
        let _ = writeln!(s, "  n{n}([Step {n}])");
    }
    for e in 0..1000 {
        let a = next(500);
        let b = (a + 1 + next(30)) % 500;
        if e % 10 == 0 {
            let _ = writeln!(s, "  n{a} -->|edge {e}| n{b}");
        } else {
            let _ = writeln!(s, "  n{a} --> n{b}");
        }
    }
    s
}

/// A state diagram near the limits: 400 states, half of them in 20
/// composites, and 991 transitions, a tenth of them labeled.
fn large_state() -> String {
    let mut state = 11u64;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let mut s = String::from("stateDiagram-v2\n  [*] --> s0\n");
    for g in 0..20 {
        let _ = writeln!(s, "  state Group{g} {{\n    [*] --> s{}", g * 10);
        for n in 0..9 {
            let _ = writeln!(s, "    s{} --> s{}", g * 10 + n, g * 10 + n + 1);
        }
        s.push_str("  }\n");
    }
    for e in 0..790 {
        let a = 200 + next(200);
        let b = 200 + (a - 200 + 1 + next(20)) % 200;
        if e % 10 == 0 {
            let _ = writeln!(s, "  s{a} --> s{b} : step {e}");
        } else {
            let _ = writeln!(s, "  s{a} --> s{b}");
        }
    }
    s
}

/// An ER diagram near the limits: 300 entities of three attributes each,
/// in 10 subgraphs, and 700 relationships, a tenth of them labeled; about
/// 42 KB of the 50 KB a diagram may take.
fn large_er() -> String {
    let mut state = 13u64;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let cards = ["||", "|o", "}o", "}|"];
    let ends = ["||", "o|", "o{", "|{"];
    let mut s = String::from("erDiagram\n");
    for g in 0..10 {
        let _ = writeln!(s, "  subgraph area{g} [Area {g}]");
        for e in 0..30 {
            let n = g * 30 + e;
            let _ = writeln!(s, "    E{n} {{");
            for a in 0..3 {
                let key = if a == 0 { " PK" } else { "" };
                let _ = writeln!(s, "      string field{a}{key}");
            }
            s.push_str("    }\n");
        }
        s.push_str("  end\n");
    }
    for r in 0..700 {
        let a = next(300);
        let b = (a + 1 + next(40)) % 300;
        let (from, to) = (cards[r % 4], ends[(r / 4) % 4]);
        let link = if r % 3 == 0 { ".." } else { "--" };
        let label = if r % 10 == 0 {
            format!("\"rel {r}\"")
        } else {
            "has".into()
        };
        let _ = writeln!(s, "  E{a} {from}{link}{to} E{b} : {label}");
    }
    s
}

/// A class diagram near the limits: 300 classes of two members each, in
/// 10 namespaces, and 700 relationships of every kind, a tenth of them
/// with cardinalities and a label.
fn large_class() -> String {
    let mut state = 17u64;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let arrows = ["<|--", "*--", "o--", "-->", "..>", "..|>", "--"];
    let mut s = String::from("classDiagram\n");
    for g in 0..10 {
        let _ = writeln!(s, "  namespace Area{g} {{");
        for c in 0..30 {
            let n = g * 30 + c;
            let _ = writeln!(
                s,
                "    class C{n} {{\n      +int id\n      +run() bool\n    }}"
            );
        }
        s.push_str("  }\n");
    }
    for r in 0..700 {
        let a = next(300);
        let b = (a + 1 + next(40)) % 300;
        let arrow = arrows[r % arrows.len()];
        if r % 10 == 0 {
            let _ = writeln!(s, "  C{a} \"1\" {arrow} \"*\" C{b} : rel {r}");
        } else {
            let _ = writeln!(s, "  C{a} {arrow} C{b}");
        }
    }
    s
}

/// A sequence diagram near the limits: 30 participants and 1000
/// messages, in fragments.
fn large_sequence() -> String {
    let mut s = String::from("sequenceDiagram\n  autonumber\n");
    for m in 0..1000 {
        if m % 50 == 0 {
            s.push_str("  loop Batch\n");
        }
        let (a, b) = (m % 30, (m * 7 + 3) % 30);
        let _ = writeln!(s, "  P{a}->>P{b}: message {m}");
        if m % 50 == 49 {
            s.push_str("  end\n");
        }
    }
    s
}

fn layout(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
) -> Vec<(Row, u64)> {
    shaped_rows_with_originals(t, folds, children, views, 0, false)
}

/// Counts the rows that stay at the start and at the end, as `relayout`
/// does to splice only the middle.
fn changed(old: &[(Row, u64)], new: &[(Row, u64)]) -> (usize, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, suffix)
}

/// Repeats the turns of the recorded multi-turn session, with ids made
/// unique and each copy later than the one before, after an idle gap, so
/// that it folds and lays out in time like one long session.
pub(crate) fn long_session(repeats: usize) -> Vec<Event> {
    parse_log(&long_log(repeats))
}

fn parse_log(log: &str) -> Vec<Event> {
    log.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The NDJSON log of `long_session`, as a server sends it.
fn long_log(repeats: usize) -> String {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/multiturn.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let recorded: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // keep the session event; leave out the close, so turns can follow.
    let (head, body) = recorded.split_first().unwrap();
    let body = &body[..body.len() - 1];
    let time =
        |v: &Value| chrono::DateTime::parse_from_rfc3339(v["time"].as_str().unwrap()).unwrap();
    // longer than flame::IDLE_MS, so the gaps fold into breaks.
    let gap = chrono::Duration::seconds(90);
    let step = time(&body[body.len() - 1]) - time(head) + gap;
    let mut values = vec![head.clone()];
    for copy in 0..repeats {
        let shift = step * i32::try_from(copy).unwrap();
        for e in body {
            let mut e = e.clone();
            suffix_ids(&mut e, copy);
            e["time"] = (time(&e) + shift).to_rfc3339().into();
            // turns of a real session have prompts of their own.
            let prompt = if e["type"] == "input" {
                Some(&mut e["input"]["text"])
            } else if e["message"]["role"] == "user" {
                Some(&mut e["message"]["text"])
            } else {
                None
            };
            if let Some(Value::String(text)) = prompt {
                text.insert_str(0, &format!("({copy}) "));
            }
            values.push(e);
        }
    }
    let mut log = String::new();
    for (i, mut v) in values.into_iter().enumerate() {
        v["seq"] = (i as u64 + 1).into();
        log.push_str(&v.to_string());
        log.push('\n');
    }
    log
}

/// Makes the ids of inputs, turns and tool calls unique to one
/// copy of the recorded turns. A shell result names its process in
/// its text as well as in its facts; both change together, or every
/// observation would be refused as a mismatch.
fn suffix_ids(v: &mut Value, copy: usize) {
    match v {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match (key.as_str(), value) {
                    ("id" | "input" | "tool_call_id", Value::String(id)) => {
                        *id = format!("{id}-{copy}");
                    }
                    ("text", Value::String(text)) => {
                        if let Ok(mut result @ Value::Object(_)) = serde_json::from_str(text)
                            && result["id"].is_string()
                        {
                            suffix_ids(&mut result, copy);
                            *text = result.to_string();
                        }
                    }
                    (_, value) => suffix_ids(value, copy),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| suffix_ids(item, copy)),
        _ => {}
    }
}

/// Refs an answer may make, more than the server keeps (5), so that
/// the view stays fast whatever a server sends.
const REFS: usize = 20;

/// A long answer with a ref in every other paragraph, each naming a
/// shell id that the long session does not have, so that each search
/// reads the whole transcript.
fn answer_with_refs() -> (String, Vec<ev_protocol::Mark>) {
    let mut answer = long_answer(24);
    let mut marks = Vec::new();
    let mut at = 0;
    for i in 0..REFS {
        let Some(found) = answer[at..].find("A closing paragraph") else {
            break;
        };
        let start = at + found;
        let link = format!("[the run {i} failed](ev:ref/sh{})", 900 + i);
        answer.insert_str(start, &format!("{link} and "));
        marks.push(ev_protocol::Mark {
            kind: ev_protocol::MARK_REF.into(),
            src: [start, start + link.len()],
            text: [start + 1, start + link.find(']').unwrap_or(1)],
            reference: format!("sh{}", 900 + i),
            calls: vec![format!("missing-{i}")],
            ..ev_protocol::Mark::default()
        });
        at = start + link.len();
    }
    (answer, marks)
}

/// An answer with 20 refs streamed frame by frame.
fn refs_stream(_: &mut App) -> Vec<Sample> {
    let (answer, marks) = answer_with_refs();
    assert!(marks.len() >= REFS, "only {} refs", marks.len());
    let mut growing = crate::markdown::Growing::default();
    let mut times = Vec::new();
    let mut end = 0;
    while end < answer.len() {
        end = (end + FRAME_BYTES).min(answer.len());
        while !answer.is_char_boundary(end) {
            end += 1;
        }
        let start = Timer::start();
        growing.update(&answer[..end]);
        black_box(growing.parts());
        times.push(start.stop());
    }
    times
}

/// Finding what the 20 refs of an answer name in the longest session.
fn refs_tips(_: &mut App) -> Vec<Sample> {
    let (answer, marks) = answer_with_refs();
    let events = long();
    let t = Transcript::from_events(events.iter());
    (0..5)
        .map(|_| {
            let start = Timer::start();
            black_box(crate::refs::tips(&t, &answer, &marks));
            start.stop()
        })
        .collect()
}

/// Turns of the image session, each with its own screenshot.
const IMAGE_TURNS: usize = 30;
/// Steps the image scroll cases take each way: the image sessions are
/// some 7,000 px tall, so a longer sweep would stop at the top.
const IMAGE_SWEEP: usize = 50;

/// A window of the image session with every thumbnail decoded, as after
/// the fetches; decoding stays out of the timings.
fn image_window(cx: &mut App) -> WindowHandle<SessionView> {
    let view = session_view(cx, &super::fixture::image_session(IMAGE_TURNS));
    view.update(cx, |view, _| {
        for t in 0..IMAGE_TURNS {
            let (w, h) = super::fixture::image_size(t);
            let thumb = crate::images::decode_thumb(&png(w / 4, h / 4, t)).unwrap();
            view.attaching.seed(&super::fixture::image_ref(t), thumb);
        }
    });
    bench::window(cx, |_, _| view)
}

/// A PNG of a gradient, different for each `seed`.
fn png(width: u32, height: u32, seed: usize) -> Vec<u8> {
    let shade = u8::try_from(seed % 200).unwrap_or(0);
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([
            shade,
            u8::try_from(x % 256).unwrap_or(0),
            u8::try_from(y % 256).unwrap_or(0),
            255,
        ])
    });
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// Frames as the reader scrolls up through 30 turns of screenshots.
fn images_scroll(cx: &mut App) -> Vec<Sample> {
    let window = image_window(cx);
    window.update(cx, |view, _, cx| at_end(view, cx)).unwrap();
    bench::draw(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            // up and back down, within the 30 turns' height.
            let step = sweep(i, IMAGE_SWEEP);
            window
                .update(cx, |view, _, cx| moving.step(view, step, cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader scrolls 30 expanded browser screenshot calls.
fn images_tool_scroll(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &super::fixture::tool_image_session(IMAGE_TURNS));
    view.update(cx, |view, cx| {
        for entry in view.turn_entries() {
            view.folds.calls.insert(super::Key::top(entry, 0));
        }
        for t in 0..IMAGE_TURNS {
            let (w, h) = super::fixture::image_size(t);
            let thumb = crate::images::decode_thumb(&png(w / 4, h / 4, t)).unwrap();
            view.attaching.seed(&super::fixture::image_ref(t), thumb);
        }
        view.relayout(true);
        at_end(view, cx);
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let mut moving = Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            let step = sweep(i, IMAGE_SWEEP);
            window
                .update(cx, |view, _, cx| moving.step(view, step, cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that add a chip above the box, then remove it.
fn images_chip(cx: &mut App) -> Vec<Sample> {
    let window = image_window(cx);
    bench::draw(cx, window);
    let attachment = ev_protocol::Attachment {
        reference: super::fixture::image_ref(0),
        name: "Screenshot 1".into(),
        mime: "image/png".into(),
        size: 400_000,
        width: 2048,
        height: 1280,
    };
    let frames = (0..120)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |view, _, _| {
                    if i % 2 == 0 {
                        view.restore_attachments(std::slice::from_ref(&attachment));
                    } else {
                        view.attaching.pending.clear();
                    }
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that each follow one audit of a goal set on the long session.
fn goal_audit(cx: &mut App) -> Vec<Sample> {
    let mut events = (*long()).clone();
    let last = events.last().map_or(0, |e| e.seq);
    let set = serde_json::from_value(json!({
        "seq": last + 1, "time": "2026-10-19T10:00:00Z", "type": "goal",
        "goal": {"id": "g", "action": "set", "objective": "Ship the parser with tests", "budget": 50},
    }))
    .expect("a goal event");
    events.push(set);
    let window = open(cx, &events);
    bench::draw(cx, window);
    let frames = (0..40_u64)
        .map(|i| {
            let e = serde_json::from_value(json!({
                "seq": last + 2 + i, "time": "2026-10-19T10:00:00Z", "type": "goal",
                "goal": {"id": "g", "action": "audit", "verdict": {
                    "turn": format!("t{i}"), "verdict": "not_done",
                    "reason": "The checks the request calls for were not shown to pass",
                }},
            }))
            .expect("an audit event");
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![Followed::Signal(Signal::Event(Box::new(e)))], cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that fold and unfold a turn near the end of the long session.
fn transcript_toggle(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let entry = view.read_with(cx, |v, _| {
        let turns = v.turn_entries();
        turns[turns.len() - 3]
    });
    let frames = (0..SCROLL_FRAMES / 2)
        .map(|_| {
            let start = Timer::start();
            view.update(cx, |v, cx| v.toggle_turn(entry, cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn transcript_fork_hover(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let rows: Vec<_> = view.read_with(cx, |v, _| {
        let first = v.list.logical_scroll_top().item_ix;
        (first..v.list.item_count())
            .filter_map(|ix| v.list.bounds_for_item(ix))
            .filter(|b| b.size.height > gpui::px(0.))
            .map(|b| b.center().y)
            .take(2)
            .collect()
    });
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            let y = rows[i % rows.len()];
            let start = Timer::start();
            view.update(cx, |v, cx| v.point_fork(Some(y), cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Synthetic long sources and structured values through the production program card.
fn program_frames(cx: &mut App, source: Option<bool>) -> Vec<Sample> {
    let events: Vec<Event> = include_str!("../terminal_demo/programs.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let view = session_view(cx, &events);
    if let Some(source) = source {
        view.update(cx, |view, cx| {
            view.inspect_program(Key::top(0, 2), source, cx);
        });
    }
    let window = bench::window(cx, |_, _| view);
    let mut frames = vec![bench::draw(cx, window)];
    for index in 0..60 {
        window
            .update(cx, |view, _, cx| {
                view.scroll_transcript(px(if index < 30 { -30. } else { 30. }), cx);
            })
            .unwrap();
        frames.push(bench::draw(cx, window));
    }
    bench::close(cx, window);
    frames
}

/// Scrolls real MCP cards; expansion includes the first inspection build.
fn mcp_frames(cx: &mut App, expanded: bool, pending: bool) -> Vec<Sample> {
    let events = super::fixture::mcp_session(256 * 1024, pending);
    let view = session_view(cx, &events);
    view.update(cx, |view, _| {
        for (entry, value) in view.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else { continue };
            for (item, value) in turn.items.iter().enumerate() {
                if matches!(value, Item::Tool(_)) {
                    let key = Key::top(entry, item);
                    view.folds.runs.insert(key);
                    if expanded {
                        view.folds.calls.insert(key);
                    }
                }
            }
        }
        view.relayout(true);
    });
    let window = bench::window(cx, |_, _| view);
    let mut frames = vec![bench::draw(cx, window)];
    for index in 0..60 {
        window
            .update(cx, |view, _, cx| {
                view.scroll_transcript(px(if index < 30 { -90. } else { 90. }), cx);
            })
            .unwrap();
        frames.push(bench::draw(cx, window));
    }
    bench::close(cx, window);
    frames
}

/// Scrolls the same synthetic reads with compact, short, folded or full output.
fn output_frames(cx: &mut App, lines: usize, expanded: bool, full: bool) -> Vec<Sample> {
    let view = session_view(cx, &super::fixture::output_session(lines));
    view.update(cx, |view, _| {
        for (entry, value) in view.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else { continue };
            for (item, value) in turn.items.iter().enumerate() {
                if matches!(value, Item::Tool(_)) {
                    let key = Key::top(entry, item);
                    view.folds.runs.insert(key);
                    if expanded {
                        view.folds.calls.insert(key);
                    }
                    if full {
                        view.folds.full.insert(key);
                    }
                }
            }
        }
        view.relayout(true);
        // saved sessions normally open at their last question; this workload
        // starts at the end so the first upward wheel steps actually move.
        view.opening = super::listing::Opening::Applied;
        view.at_tail.set(false);
        view.list.scroll_to(gpui::ListOffset {
            item_ix: view.rows.len(),
            offset_in_item: px(0.),
        });
    });
    let window = bench::window(cx, |_, _| view);
    bench::render(cx, window);
    let mut moving = 0;
    let mut cards = rustc_hash::FxHashSet::default();
    let frames = (0..120)
        .map(|index| {
            let before = window
                .update(cx, |view, _, cx| {
                    let before = view.list.logical_scroll_top();
                    view.scroll_transcript(px(if index < 60 { -90. } else { 90. }), cx);
                    before
                })
                .unwrap();
            let sample = bench::render(cx, window);
            // validate the exercised viewport outside the frame timer.
            window
                .update(cx, |view, _, _| {
                    let after = view.list.logical_scroll_top();
                    moving += usize::from(
                        before.item_ix != after.item_ix
                            || before.offset_in_item != after.offset_in_item,
                    );
                    let viewport = view.list.viewport_bounds();
                    for ix in after.item_ix..view.rows.len() {
                        let Some(bounds) = view.list.bounds_for_item(ix) else {
                            break;
                        };
                        if bounds.top() >= viewport.bottom() {
                            break;
                        }
                        if bounds.bottom() > viewport.top()
                            && let (Row::Item(entry, item) | Row::Nested(entry, item), _) =
                                view.rows[ix]
                        {
                            if !matches!(view.transcript.entries.get(entry), Some(Entry::Turn(turn))
                            if matches!(turn.items.get(item), Some(Item::Tool(_))))
                            {
                                continue;
                            }
                            let key = Key::top(entry, item);
                            assert_eq!(view.folds.calls.contains(&key), expanded);
                            assert_eq!(view.folds.full.contains(&key), full);
                            cards.insert((entry, item));
                        }
                    }
                })
                .unwrap();
            sample
        })
        .collect();
    if lines == 200 && expanded && !full {
        assert!(
            moving >= 100,
            "compact fixture moved only {moving}/120 frames"
        );
        assert!(
            cards.len() >= 3,
            "compact fixture visited only {} cards",
            cards.len()
        );
    }
    let (viewport, scale) = window
        .update(cx, |view, window, _| {
            (view.list.viewport_bounds(), window.scale_factor())
        })
        .unwrap();
    eprintln!(
        "output fixture: lines={lines} expanded={expanded} full={full} moving={moving}/120 cards={} viewport={viewport:?} scale={scale}",
        cards.len()
    );
    bench::close(cx, window);
    frames
}

/// Appends many durable observations while the real terminal tail stays bounded.
fn terminal_append(cx: &mut App) -> Vec<Sample> {
    let events: Vec<Event> =
        include_str!("../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
            .lines()
            .take(6)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let window = open(cx, &events);
    bench::draw(cx, window);
    let output = "synthetic output line for bounded terminal replay\n".repeat(40);
    let frames = (0..150).map(|i| {
        let seq = 7 + i * 2;
        let call = format!("poll-{i}");
        let values = [
            json!({"seq":seq,"time":"2026-10-20T12:00:00Z","type":"message","message":{
                "role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"action":"poll","id":"sh-demo"}}]}}),
            json!({"seq":seq+1,"time":"2026-10-20T12:00:00Z","type":"message","message":{
                "role":"tool","tool_call_id":call,"text":json!({"id":"sh-demo","running":true,"exit_code":null,"output":output}).to_string()}}),
        ];
        let batch = values.into_iter().map(|v| Followed::Signal(Signal::Event(Box::new(serde_json::from_value(v).unwrap())))).collect();
        let start = Timer::start();
        window.update(cx, |view, _, cx| view.apply_sync(batch, cx)).unwrap();
        start.stop() + bench::draw(cx, window)
    }).collect();
    bench::close(cx, window);
    frames
}

fn subagent_stream(cx: &mut App) -> Vec<Sample> {
    let view = session_view(cx, &long());
    let (events, turn, last) = streaming_session(1);
    let calls: Vec<(usize, usize)> = view.update(cx, |view, _| {
        let entry = view.transcript.entries.len() - 1;
        (0..4)
            .map(|item| {
                let call = (entry, item);
                let mut child = Child::new("perf".into(), format!("child-{item}"));
                child.apply(replay(&events));
                view.children.insert(call, child);
                call
            })
            .collect()
    });
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let answer = long_answer(30);
    let mut offsets = [0; 4];
    let frames = (0..120)
        .map(|i| {
            let n = i % calls.len();
            let mut end = (offsets[n] + STREAM_BYTES).min(answer.len());
            while !answer.is_char_boundary(end) {
                end += 1;
            }
            let text: Event = serde_json::from_value(json!({
                "time": last.to_rfc3339(), "type": "text",
                "text": {"turn": turn, "offset": offsets[n], "delta": &answer[offsets[n]..end]},
            }))
            .unwrap();
            offsets[n] = end;
            let start = Timer::start();
            view.update(cx, |view, cx| {
                view.child_changed(
                    calls[n],
                    vec![Followed::Signal(Signal::Event(Box::new(text)))],
                    cx,
                );
            });
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

#[cfg(test)]
mod tests {
    /// Every timed frame of a scroll case moves the transcript: `Moving`
    /// fails a case that starts at an end it then scrolls toward.
    #[gpui::test]
    fn scroll_cases_move_every_frame(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for case in [
                super::transcript_scroll,
                super::inspector_scroll,
                super::diff_scroll,
                super::markdown_scroll,
                super::images_scroll,
                super::images_tool_scroll,
            ] {
                assert!(!case(cx).is_empty());
            }
        });
    }

    /// The stream cases show the streamed answer as it grows.
    #[gpui::test]
    fn stream_cases_follow_the_answer(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| assert!(!super::stream_frames(cx, crate::bench::draw).is_empty()));
    }

    #[test]
    fn output_fixture_exercises_hidden_lines_without_byte_truncation() {
        let events = super::super::fixture::output_session(200);
        let transcript = ev_protocol::Transcript::from_events(events.iter());
        let results: Vec<_> = transcript
            .entries
            .iter()
            .filter_map(|entry| {
                let ev_protocol::Entry::Turn(turn) = entry else {
                    return None;
                };
                Some(turn.items.iter().filter_map(|item| {
                    let ev_protocol::Item::Tool(tool) = item else {
                        return None;
                    };
                    assert_eq!(tool.call.name, "read_file");
                    tool.result.as_ref()
                }))
            })
            .flatten()
            .collect();
        assert_eq!(results.len(), 20);
        for result in results {
            assert_eq!(result.text.lines().count(), 200);
            assert!(result.text.len() < 20_000);
        }
    }

    #[test]
    fn long_session_folds_every_shell_result() {
        let events = super::long();
        let results = events
            .iter()
            .filter(|e| {
                e.message
                    .as_ref()
                    .is_some_and(|m| m.facts.as_ref().is_some_and(|f| f.shell.is_some()))
            })
            .count();
        let transcript = ev_protocol::Transcript::from_events(events.iter());
        let observed: usize = (0..transcript.entries.len())
            .flat_map(|entry| (0..64).map(move |item| (entry, item)))
            .filter_map(|at| transcript.shells.process(at).filter(|p| p.origin == at))
            .map(|p| p.observations.len())
            .sum();
        assert!(results > 0);
        assert_eq!(observed, results);
    }
}
