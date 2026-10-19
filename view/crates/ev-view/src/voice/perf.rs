//! Cases for `ev-view perf` of the voice on the long session: frames of
//! the level meter, which redraw only the meter over a cached session
//! view as the window does, and lines streaming in as they are spoken.

use std::time::{Duration, Instant};

use ev_client::{VOICE_LIVE, VoiceFrame, VoiceLine, VoiceSignal, VoiceState};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Window, div,
};

use super::{Voice, VoiceHub};
use crate::bench::{self, Case};
use crate::session::SessionView;

pub const CASES: &[Case] = &[
    // a frame of the meter costs the meter and the root that holds it,
    // not the session view: about 0.2 ms, and some 1.5 ms for the frame
    // that starts it moving.
    Case::new("voice.level", 2_000, voice_level),
    // a partial line grows the last row: the hub, the rows of the lines
    // being spoken, and the frame; a final one adds a note.
    Case::new("voice.transcript", 8_333, voice_transcript),
];

const FRAMES: usize = 200;

/// The window's frame as the root draws it: the session view cached, the
/// meter over it.
struct Frame {
    session: Entity<SessionView>,
    meter: Entity<super::Meter>,
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut style = StyleRefinement::default();
        style.size.width = Some(gpui::relative(1.).into());
        style.size.height = Some(gpui::relative(1.).into());
        div()
            .size_full()
            .child(AnyView::from(self.session.clone()).cached(style))
            .child(self.meter.clone())
    }
}

/// A hub with the voice live on the perf session, set as the window's.
fn live_hub(cx: &mut App) -> Entity<Voice> {
    let hub = cx.new(Voice::offline);
    cx.set_global(VoiceHub(hub.clone()));
    let state = VoiceState {
        status: VOICE_LIVE.into(),
        machine: "perf".into(),
        session: "perf".into(),
        ..VoiceState::default()
    };
    signal(cx, &hub, VoiceFrame::State(state));
    hub
}

fn signal(cx: &mut App, hub: &Entity<Voice>, frame: VoiceFrame) {
    hub.update(cx, |v, cx| v.signal(VoiceSignal::Frame(frame), cx));
}

/// Frames of the meter while the voice speaks, each after a level frame.
fn voice_level(cx: &mut App) -> Vec<Duration> {
    let hub = live_hub(cx);
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long());
    let meter = hub.read(cx).meter.clone();
    // the root lets the meter draw while it shows the voice's session.
    meter.read(cx).visible.set(true);
    let window = bench::window(cx, |_, cx| cx.new(|_| Frame { session, meter }));
    bench::draw(cx, window);
    bench::draw(cx, window);
    let mut phase: f32 = 0.;
    let frames = (0..FRAMES)
        .map(|_| {
            phase += 0.7;
            let level = 0.05 + 0.1 * phase.sin().abs();
            signal(
                cx,
                &hub,
                VoiceFrame::Level {
                    mic: level,
                    out: 0.02,
                },
            );
            // the animation asks for the next frame by notifying the meter.
            let meter = hub.read(cx).meter.clone();
            meter.update(cx, |_, cx| cx.notify());
            bench::draw(cx, window)
        })
        .collect();
    assert!(hub.read(cx).meter.read(cx).animating(), "the meter moves");
    bench::close(cx, window);
    cx.remove_global::<VoiceHub>();
    frames
}

/// Lines spoken word by word over the long session: each partial frame
/// and the frame after it, and a final line every dozen words.
fn voice_transcript(cx: &mut App) -> Vec<Duration> {
    let hub = live_hub(cx);
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long());
    let window = bench::window(cx, |_, _| session);
    bench::draw(cx, window);
    let words: Vec<&str> = "can you run the tests on the build machine and tell me which of them failed and why they failed"
        .split(' ')
        .collect();
    let mut frames = Vec::new();
    for i in 0..FRAMES {
        let line = i / words.len();
        let count = i % words.len() + 1;
        let done = count == words.len();
        let frame = VoiceFrame::Line(VoiceLine {
            id: format!("perf-{line}"),
            role: if line.is_multiple_of(2) {
                "user"
            } else {
                "assistant"
            }
            .into(),
            text: words[..count].join(" "),
            done,
        });
        let start = Instant::now();
        signal(cx, &hub, frame);
        bench::draw(cx, window);
        frames.push(start.elapsed());
    }
    bench::close(cx, window);
    cx.remove_global::<VoiceHub>();
    frames
}
