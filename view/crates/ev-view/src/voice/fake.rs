//! A scripted voice for developing the UI without a microphone or the
//! voice backend, in debug builds with `EV_VOICE_FAKE=1`. It emits the
//! frames of `/v1/voice/events`: state, levels, lines as they are spoken,
//! and the status of the work it hands to the session, which it submits
//! for real, with the lines, to the session's server.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Sender;
use ev_client::{
    Client, REQUEST_ACCEPTED, REQUEST_DONE, REQUEST_FAILED, REQUEST_RUNNING, REQUEST_SENT,
    VOICE_CONNECTING, VOICE_LIVE, VOICE_MUTED, VOICE_OFF, VoiceAction, VoiceFrame, VoiceLine,
    VoiceRequest, VoiceSignal, VoiceState,
};
use gpui::{Context, Task};

use super::{Target, Voice};

/// Who speaks now: nobody, the person, or the voice.
const NOBODY: u8 = 0;
const PERSON: u8 = 1;
const VOICE: u8 = 2;

struct Run {
    stop: AtomicBool,
    muted: AtomicBool,
    speaker: AtomicU8,
    machine: String,
    session: String,
    client: Client,
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn state(&self, status: &str) -> VoiceFrame {
        VoiceFrame::State(VoiceState {
            status: status.into(),
            machine: self.machine.clone(),
            session: self.session.clone(),
            since: Some(chrono::Utc::now().fixed_offset()),
            voice: "maple".into(),
            error: String::new(),
        })
    }

    fn record(&self, action: &str, role: &str, text: &str) {
        let voice = ev_protocol::Voice {
            action: action.into(),
            role: role.into(),
            text: text.into(),
            by: String::new(),
        };
        let _ = self.client.append_voice(&self.session, &voice);
    }
}

pub struct Fake {
    tx: Sender<VoiceSignal>,
    run: Option<Arc<Run>>,
    _deliver: Task<()>,
}

impl Fake {
    pub fn wanted() -> bool {
        std::env::var("EV_VOICE_FAKE").is_ok_and(|v| v == "1")
    }

    pub fn new(cx: &mut Context<Voice>) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let deliver = crate::feed::deliver(rx, cx, super::Voice::signal);
        Self {
            tx,
            run: None,
            _deliver: deliver,
        }
    }

    pub fn start(&mut self, target: Target) {
        self.end();
        let run = Arc::new(Run {
            stop: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            speaker: AtomicU8::new(NOBODY),
            machine: target.machine,
            session: target.session,
            client: target.client,
        });
        self.run = Some(run.clone());
        let tx = self.tx.clone();
        thread::spawn(move || script(&run, &tx));
    }

    pub fn act(&mut self, action: &VoiceAction) {
        let Some(run) = self.run.clone() else { return };
        match action {
            VoiceAction::Stop => {
                self.end();
                let _ = self.tx.try_send(VoiceSignal::Frame(run.state(VOICE_OFF)));
            }
            VoiceAction::Mute | VoiceAction::Unmute => {
                let mute = matches!(action, VoiceAction::Mute);
                run.muted.store(mute, Ordering::Relaxed);
                let status = if mute { VOICE_MUTED } else { VOICE_LIVE };
                let _ = self.tx.try_send(VoiceSignal::Frame(run.state(status)));
            }
            VoiceAction::Start { .. } => {}
        }
    }

    fn end(&mut self) {
        if let Some(run) = self.run.take() {
            run.stop.store(true, Ordering::Relaxed);
            let client = run.client.clone();
            let session = run.session.clone();
            thread::spawn(move || {
                let end = ev_protocol::Voice {
                    action: ev_protocol::VOICE_END.into(),
                    ..Default::default()
                };
                let _ = client.append_voice(&session, &end);
            });
        }
    }
}

fn send(tx: &Sender<VoiceSignal>, frame: VoiceFrame) {
    let _ = tx.send_blocking(VoiceSignal::Frame(frame));
}

/// Waits, and says whether the voice still runs.
fn wait(run: &Run, ms: u64) -> bool {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        if run.stopped() {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    !run.stopped()
}

fn script(run: &Arc<Run>, tx: &Sender<VoiceSignal>) {
    send(tx, run.state(VOICE_CONNECTING));
    if !wait(run, 1200) {
        return;
    }
    run.record(ev_protocol::VOICE_START, "", "");
    send(tx, run.state(VOICE_LIVE));
    {
        let (run, tx) = (run.clone(), tx.clone());
        thread::spawn(move || levels(&run, &tx));
    }
    let lines: [(&str, &str); 2] = [
        (
            ev_protocol::ROLE_USER,
            "Can you run the tests on xps and tell me what failed?",
        ),
        (
            ev_protocol::ROLE_ASSISTANT,
            "Sure. I'll ask the session to run them and let you know.",
        ),
    ];
    let mut n = 0;
    for (role, text) in lines {
        if !wait(run, 700) || !say(run, tx, &mut n, role, text) {
            return;
        }
    }
    if !delegate(run, tx) {
        return;
    }
    say(
        run,
        tx,
        &mut n,
        ev_protocol::ROLE_ASSISTANT,
        "All right, the tests ran. Check the session for what it found.",
    );
}

/// Speaks a line word by word, as partial frames, then its final frame,
/// and records it in the session's log.
fn say(run: &Run, tx: &Sender<VoiceSignal>, n: &mut usize, role: &str, text: &str) -> bool {
    *n += 1;
    let id = format!("fake-{n}");
    let speaker = if role == ev_protocol::ROLE_USER {
        PERSON
    } else {
        VOICE
    };
    run.speaker.store(speaker, Ordering::Relaxed);
    let words: Vec<&str> = text.split(' ').collect();
    for count in 1..=words.len() {
        if !wait(run, 180) {
            return false;
        }
        let line = VoiceLine {
            id: id.clone(),
            role: role.into(),
            text: words[..count].join(" "),
            done: false,
        };
        send(tx, VoiceFrame::Line(line));
    }
    run.speaker.store(NOBODY, Ordering::Relaxed);
    let line = VoiceLine {
        id,
        role: role.into(),
        text: text.into(),
        done: true,
    };
    send(tx, VoiceFrame::Line(line));
    run.record(ev_protocol::VOICE_UTTERANCE, role, text);
    true
}

/// Hands work to the session as a voice delegation and reports its
/// status as it moves on.
fn delegate(run: &Run, tx: &Sender<VoiceSignal>) -> bool {
    let input = ev_client::new_input_id();
    let text = "Run the test suite on xps and report which tests fail, with the error of each.";
    let request = |status: &str| {
        VoiceFrame::Request(VoiceRequest {
            id: "fake-request".into(),
            input: input.clone(),
            text: text.into(),
            status: status.into(),
            revision: 1,
        })
    };
    if !wait(run, 500) {
        return false;
    }
    send(tx, request(REQUEST_SENT));
    // the voice sends as the client that started it, which takes control.
    let _ = run.client.claim(&run.session);
    let submitted = run.client.submit(
        &run.session,
        &ev_protocol::Input {
            id: input.clone(),
            text: text.into(),
            mode: ev_protocol::STEER.into(),
            voice: Some(ev_protocol::VoiceInput {
                request: "fake-request".into(),
                human: "Can you run the tests on xps and tell me what failed?".into(),
                revision: 1,
                correction: false,
            }),
            ..Default::default()
        },
    );
    if submitted.is_err() {
        send(tx, request(REQUEST_FAILED));
        return true;
    }
    for (ms, status) in [
        (600, REQUEST_ACCEPTED),
        (900, REQUEST_RUNNING),
        (5000, REQUEST_DONE),
    ] {
        if !wait(run, ms) {
            return false;
        }
        send(tx, request(status));
    }
    true
}

/// Levels at 20 a second: speech from whoever speaks, near silence
/// otherwise.
fn levels(run: &Run, tx: &Sender<VoiceSignal>) {
    let start = Instant::now();
    while !run.stopped() {
        let t = start.elapsed().as_secs_f32();
        let speech = 0.35 + 0.25 * (t * 9.).sin().abs() + 0.15 * (t * 23.).sin();
        let speaker = run.speaker.load(Ordering::Relaxed);
        let muted = run.muted.load(Ordering::Relaxed);
        let mic = if muted {
            0.
        } else if speaker == PERSON {
            speech
        } else {
            0.01
        };
        let out = if speaker == VOICE { speech } else { 0. };
        send(tx, VoiceFrame::Level { mic, out });
        thread::sleep(Duration::from_millis(50));
    }
}
