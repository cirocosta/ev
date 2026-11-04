//! Voice: the one spoken conversation the local server attaches to a
//! session. One hub follows it for the whole window: the session view
//! shows its bar and lines, the sidebar its mark, and a meter over the
//! window draws its levels, so that a level frame redraws only that.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ev_client::{
    Client, Endpoint, VOICE_ERROR, VOICE_LIVE, VOICE_MUTED, VoiceAction, VoiceFrame, VoiceLine,
    VoiceRequest, VoiceSignal, VoiceState,
};
use ev_gui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};

mod bar;
mod meter;
#[cfg(feature = "perf")]
pub mod perf;

pub use bar::{Bar, bar, delegation, inspector_line, quiet_button, sidebar_mark, spoken};
pub use meter::{Levels, Meter, mic_slot, slot};

ev_gui::actions!(ev_view, [ToggleVoice]);

/// The window's voice, for the views that show it.
pub struct VoiceHub(pub Entity<Voice>);

impl Global for VoiceHub {}

/// The voice, if the window follows one.
pub fn hub(cx: &App) -> Option<Entity<Voice>> {
    cx.try_global::<VoiceHub>().map(|h| h.0.clone())
}

/// What the hub tells the views besides redrawing them.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// The voice started, stopped, moved, muted, or failed.
    Changed,
    /// A composer action received its HTTP answer, not just a stream update.
    Accepted {
        session: String,
        draft: u64,
        accepted: bool,
    },
    /// A final line was spoken in the session the voice is on.
    Spoken {
        session: String,
        role: String,
        text: String,
    },
}

/// Why the voice does not work, for the session it was meant for, until
/// the reader retries or dismisses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub text: String,
    pub machine: String,
    pub session: String,
}

/// The session a voice starts on, and the client of the view that asks,
/// whose id the voice uses to send input, so that the view keeps control.
pub struct Target {
    pub machine: String,
    pub session: String,
    pub client: Client,
}

pub struct Voice {
    /// The local server, which owns the microphone.
    endpoint: Endpoint,
    pub state: VoiceState,
    /// Whether the local server has voice; `None` until it says.
    pub supported: Option<bool>,
    /// The lines being spoken, partial until their final frame.
    pub lines: Vec<VoiceLine>,
    /// The work the voice handed to its session, by input id.
    pub requests: HashMap<String, VoiceRequest>,
    /// Whether the voice speaks now, from the speaker's level.
    pub speaking: bool,
    quiet_since: Option<Instant>,
    /// When the speaker was last heard, and the check that ends speaking
    /// once level frames stop or fall quiet.
    heard: Option<Instant>,
    quiet_check: Option<Task<()>>,
    pub problem: Option<Problem>,
    /// An action on its way.
    pub busy: bool,
    /// The name of this machine, so that a remote session shows where it
    /// runs.
    pub local: String,
    pub levels: Rc<Cell<Levels>>,
    pub meter: Entity<Meter>,
    _follow: Task<()>,
}

impl EventEmitter<VoiceEvent> for Voice {}

/// The speaker's level, as the meter shows it, that counts as speech, and
/// how long it stays under the quiet level before the voice counts as
/// listening again.
const SPEECH: f32 = 0.35;
const QUIET: f32 = 0.2;
const PAUSE: Duration = Duration::from_millis(700);

impl Voice {
    /// The hub of the local server at `endpoint`, following its voice.
    pub fn new(endpoint: Endpoint, cx: &mut Context<Self>) -> Self {
        let follow = Self::follow(&endpoint, cx);
        Self::with(endpoint, None, follow, cx)
    }

    /// A hub that follows no server, fed frames by `signal`, for perf
    /// cases and tests.
    #[cfg(any(test, feature = "perf"))]
    pub fn offline(cx: &mut Context<Self>) -> Self {
        let endpoint = Endpoint::Socket("/nonexistent/ev-view-voice.sock".into());
        Self::with(endpoint, Some(true), Task::ready(()), cx)
    }

    fn with(
        endpoint: Endpoint,
        supported: Option<bool>,
        follow: Task<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        let levels = Rc::new(Cell::new(Levels::default()));
        let meter = cx.new(|_| Meter::new(levels.clone()));
        Self {
            endpoint,
            state: VoiceState::default(),
            supported,
            lines: Vec::new(),
            requests: HashMap::new(),
            speaking: false,
            quiet_since: None,
            heard: None,
            quiet_check: None,
            problem: None,
            busy: false,
            local: String::new(),
            levels,
            meter,
            _follow: follow,
        }
    }

    fn follow(endpoint: &Endpoint, cx: &mut Context<Self>) -> Task<()> {
        let client = Client::new(endpoint.clone(), ev_client::new_client_id("ev-view"));
        crate::feed::deliver(
            crate::feed::voice(client),
            cx,
            |voice, signal, cx| match signal {
                Ok(signal) => voice.signal(signal, cx),
                Err(_) => voice.unfollowed(cx),
            },
        )
    }

    /// The voice's state when it is attached to, or failed on, a session.
    /// Sessions are matched by id, which is unique across machines: the
    /// server names its own machine as it knows it, which may differ from
    /// the name a listing gives it.
    pub fn on(&self, session: &str) -> Option<&VoiceState> {
        let s = &self.state;
        (s.session == session && (s.attached() || s.status == VOICE_ERROR)).then_some(s)
    }

    /// The problem to show for a session.
    pub fn problem_on(&self, machine: &str, session: &str) -> Option<&Problem> {
        self.problem
            .as_ref()
            .filter(|p| p.session == session && (p.machine == machine || p.machine.is_empty()))
    }

    /// Whether the voice hears a test file rather than the microphone.
    pub fn test_audio(&self) -> bool {
        self.state.source == ev_client::VOICE_SOURCE_FILE
    }

    /// Where the session runs, when that is not this machine.
    pub fn remote<'a>(&self, machine: &'a str) -> Option<&'a str> {
        (!self.local.is_empty() && machine != self.local).then_some(machine)
    }

    /// The state word of the bar.
    pub fn word(&self) -> &'static str {
        match self.state.status.as_str() {
            VOICE_LIVE if self.speaking => "Speaking",
            VOICE_LIVE => "Listening",
            VOICE_MUTED => "Muted",
            VOICE_ERROR => "Voice stopped",
            _ => "Connecting",
        }
    }

    pub(crate) fn signal(&mut self, signal: VoiceSignal, cx: &mut Context<Self>) {
        match signal {
            VoiceSignal::Frame(frame) => self.frame(frame, cx),
            VoiceSignal::Lost(why) => {
                self.supported = self.supported.or(Some(true));
                if self.state.attached() {
                    let s = &self.state;
                    self.problem = Some(Problem {
                        text: format!("Lost the voice connection to the local ev server: {why}"),
                        machine: s.machine.clone(),
                        session: s.session.clone(),
                    });
                    self.set_state(VoiceState::default(), cx);
                }
            }
        }
    }

    /// The follow ended for good, as against a server without voice.
    fn unfollowed(&mut self, cx: &mut Context<Self>) {
        self.supported = Some(false);
        if self.state.attached() {
            self.set_state(VoiceState::default(), cx);
        }
    }

    fn frame(&mut self, frame: VoiceFrame, cx: &mut Context<Self>) {
        self.supported = Some(true);
        match frame {
            VoiceFrame::State(state) => self.set_state(state, cx),
            VoiceFrame::Level { mic, out } => self.level(mic, out, cx),
            VoiceFrame::Line(line) => self.line(line, cx),
            VoiceFrame::Request(request) => {
                if request.input.is_empty() {
                    return;
                }
                let key = request.input.clone();
                if self.requests.get(&key) != Some(&request) {
                    self.requests.insert(key, request);
                    cx.notify();
                }
            }
        }
    }

    fn set_state(&mut self, state: VoiceState, cx: &mut Context<Self>) {
        if state == self.state {
            return;
        }
        let moved = state.session != self.state.session;
        if state.status == VOICE_ERROR {
            self.problem = Some(Problem {
                text: friendly(&state.error),
                machine: state.machine.clone(),
                session: state.session.clone(),
            });
        } else if state.attached() {
            self.problem = None;
        }
        if !state.attached() || moved {
            self.lines.clear();
            self.speaking = false;
            self.levels.set(Levels::default());
        }
        if moved {
            self.requests.clear();
        }
        let muted = state.status == VOICE_MUTED;
        self.state = state;
        self.meter.update(cx, |m, cx| {
            m.set_muted(muted);
            cx.notify();
        });
        cx.emit(VoiceEvent::Changed);
        cx.notify();
    }

    /// Shows a dictation's microphone level, a raw RMS as voice level
    /// frames carry; dictation runs only while the voice is off.
    pub fn dictation_level(&mut self, rms: f32, cx: &mut Context<Self>) {
        self.level(rms, 0., cx);
    }

    fn level(&mut self, mic: f32, out: f32, cx: &mut Context<Self>) {
        let (mic, out) = (loudness(mic), loudness(out));
        let now = Instant::now();
        self.levels.set(Levels {
            mic,
            out,
            at: Some(now),
        });
        // a quiet meter starts moving again; a moving one reads the
        // levels itself on each frame.
        let meter = self.meter.read(cx);
        let waiting = meter.visible.get() && !meter.animating();
        if waiting && self.levels.get().loud(now) {
            self.meter.update(cx, |_, cx| cx.notify());
        }
        let speaking = if out >= SPEECH {
            self.quiet_since = None;
            self.heard = Some(now);
            true
        } else if out < QUIET {
            let since = *self.quiet_since.get_or_insert(now);
            self.speaking && now.duration_since(since) < PAUSE
        } else {
            self.speaking
        };
        if speaking != self.speaking {
            self.speaking = speaking;
            cx.notify();
        }
        if self.speaking && self.quiet_check.is_none() {
            self.quiet_check = Some(Self::check_quiet(cx));
        }
    }

    /// Ends speaking once the speaker has not been heard for a pause,
    /// even when level frames stop coming.
    fn check_quiet(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PAUSE).await;
                let done = this.update(cx, |voice, cx| {
                    let heard = voice.heard.is_some_and(|at| at.elapsed() < PAUSE);
                    if voice.speaking && !heard {
                        voice.speaking = false;
                        cx.notify();
                    }
                    if !voice.speaking {
                        voice.quiet_check = None;
                    }
                    !voice.speaking
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
    }

    fn line(&mut self, line: VoiceLine, cx: &mut Context<Self>) {
        let at = self.lines.iter().position(|l| l.id == line.id);
        if line.done {
            if let Some(at) = at {
                self.lines.remove(at);
            }
            let text = line.text.trim();
            if !text.is_empty() {
                cx.emit(VoiceEvent::Spoken {
                    session: self.state.session.clone(),
                    role: line.role,
                    text: text.to_string(),
                });
            }
        } else {
            match at {
                Some(at) if self.lines[at] == line => return,
                Some(at) => self.lines[at] = line,
                None => self.lines.push(line),
            }
        }
        cx.notify();
    }

    /// Whether the state the stream gave is newer than an answered
    /// `state`: the answer to a start says connecting, and the stream may
    /// already say live, muted, or failed there.
    fn newer_than(&self, state: &VoiceState) -> bool {
        state.status == ev_client::VOICE_CONNECTING
            && self.state.session == state.session
            && self.state.status != ev_client::VOICE_CONNECTING
    }

    /// Starts the voice on a session, moving it there when it is live on
    /// another.
    pub fn start(&mut self, target: Target, cx: &mut Context<Self>) {
        self.start_draft(target, None, cx);
    }

    pub fn start_draft(&mut self, target: Target, draft: Option<u64>, cx: &mut Context<Self>) {
        self.problem = None;
        // the server takes an empty machine as its own.
        let machine = if target.machine == self.local {
            String::new()
        } else {
            target.machine.clone()
        };
        let action = VoiceAction::Start {
            machine,
            session: target.session.clone(),
        };
        // the state answered names the session; until then, it shows as
        // connecting there.
        let mut connecting = VoiceState {
            status: ev_client::VOICE_CONNECTING.into(),
            machine: target.machine.clone(),
            session: target.session.clone(),
            ..VoiceState::default()
        };
        connecting.voice.clone_from(&self.state.voice);
        self.set_state(connecting, cx);
        let client = Client::new(self.endpoint.clone(), target.client.id());
        self.act(
            client,
            action,
            Some((target.machine, target.session)),
            draft,
            cx,
        );
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.stop_draft(None, cx);
    }

    pub fn stop_draft(&mut self, draft: Option<u64>, cx: &mut Context<Self>) {
        self.problem = None;
        self.request(VoiceAction::Stop, draft, cx);
    }

    pub fn mute(&mut self, mute: bool, cx: &mut Context<Self>) {
        self.mute_draft(mute, None, cx);
    }

    pub fn mute_draft(&mut self, mute: bool, draft: Option<u64>, cx: &mut Context<Self>) {
        self.request(
            if mute {
                VoiceAction::Mute
            } else {
                VoiceAction::Unmute
            },
            draft,
            cx,
        );
    }

    /// Forgets the problem shown.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.problem.take().is_some() {
            cx.notify();
        }
    }

    fn request(&mut self, action: VoiceAction, draft: Option<u64>, cx: &mut Context<Self>) {
        let client = Client::new(self.endpoint.clone(), ev_client::new_client_id("ev-view"));
        let target = Some((self.state.machine.clone(), self.state.session.clone()));
        self.act(client, action, target, draft, cx);
    }

    /// Sends an action and takes the state it answers; a failure shows
    /// as a problem on the session it was for.
    fn act(
        &mut self,
        client: Client,
        action: VoiceAction,
        target: Option<crate::SessionKey>,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let answer = cx
                .background_executor()
                .spawn(async move { client.voice_action(&action) })
                .await;
            let _ = this.update(cx, |voice, cx| {
                voice.busy = false;
                if let Some(event) = acceptance(target.as_ref(), draft, answer.is_ok()) {
                    cx.emit(event);
                }
                match answer {
                    // the stream may have moved past the state the request
                    // answered, such as from connecting to live.
                    Ok(state) if !voice.newer_than(&state) => voice.set_state(state, cx),
                    Ok(_) => {}
                    Err(err) => {
                        let text = match &err {
                            ev_client::Error::Refused { status: 404, .. } => {
                                voice.supported = Some(false);
                                "This ev server has no voice yet. Update ev and restart its server, then retry.".to_string()
                            }
                            err => friendly(&err.to_string()),
                        };
                        if let Some((machine, session)) = target {
                            voice.problem = Some(Problem {
                                text,
                                machine,
                                session,
                            });
                        }
                        if voice.state.status == ev_client::VOICE_CONNECTING {
                            voice.set_state(VoiceState::default(), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

// toolbar actions have no receipt and cannot acknowledge a composer draft.
fn acceptance(
    target: Option<&crate::SessionKey>,
    draft: Option<u64>,
    accepted: bool,
) -> Option<VoiceEvent> {
    Some(VoiceEvent::Accepted {
        session: target?.1.clone(),
        draft: draft?,
        accepted,
    })
}

/// How loud a raw RMS level sounds, from 0 at -50 dB to 1 at -10 dB, so
/// that ordinary speech fills most of the meter and room noise none.
pub fn loudness(rms: f32) -> f32 {
    if rms <= 0. {
        return 0.;
    }
    ((20. * rms.log10() + 50.) / 40.).clamp(0., 1.)
}

/// An error of the voice in words that say what to do next.
pub fn friendly(error: &str) -> String {
    let lower = error.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if any(&["microphone", "permission", "not authorized", "tcc"]) {
        "ev cannot use the microphone. Allow it in System Settings > Privacy & Security > Microphone, then retry.".into()
    } else if any(&[
        "subscription",
        "login",
        "log in",
        "unauthorized",
        "401",
        "403",
        "auth",
    ]) {
        "Voice needs a ChatGPT subscription. Log in with codex login, then retry.".into()
    } else if error.trim().is_empty() {
        "Voice stopped".into()
    } else {
        crate::cards::capitalize(error.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_composer_http_results_acknowledge_drafts() {
        let target = ("machine".into(), "session".into());
        assert_eq!(acceptance(Some(&target), None, true), None);
        for accepted in [false, true] {
            assert_eq!(
                acceptance(Some(&target), Some(42), accepted),
                Some(VoiceEvent::Accepted {
                    session: "session".into(),
                    draft: 42,
                    accepted,
                })
            );
        }
    }

    fn frame(cx: &mut ev_gui::TestAppContext, hub: &Entity<Voice>, frame: VoiceFrame) {
        hub.update(cx, |v, cx| v.signal(VoiceSignal::Frame(frame), cx));
    }

    fn line(id: &str, text: &str, done: bool) -> VoiceFrame {
        VoiceFrame::Line(VoiceLine {
            id: id.into(),
            role: "user".into(),
            text: text.into(),
            done,
        })
    }

    /// Partial lines replace each other; the final one leaves the lines
    /// and is told as spoken on the voice's session. Speech from the
    /// speaker reads as speaking until a pause.
    #[ev_gui::test]
    fn lines_and_levels_follow_the_frames(cx: &mut ev_gui::TestAppContext) {
        let hub = cx.new(Voice::offline);
        let spoken = Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = spoken.clone();
        cx.update(|cx| {
            cx.subscribe(&hub, move |_, e: &VoiceEvent, _| {
                heard.borrow_mut().push(e.clone());
            })
            .detach();
        });
        let live = VoiceState {
            status: VOICE_LIVE.into(),
            machine: "air".into(),
            session: "s1".into(),
            ..VoiceState::default()
        };
        frame(cx, &hub, VoiceFrame::State(live));
        frame(cx, &hub, line("u1", "run", false));
        frame(cx, &hub, line("u1", "run the tests", false));
        hub.read_with(cx, |v, _| {
            assert_eq!(v.lines.len(), 1);
            assert_eq!(v.lines[0].text, "run the tests");
            assert!(v.on("s1").is_some() && v.on("s2").is_none());
            assert_eq!(v.word(), "Listening");
        });
        frame(cx, &hub, line("u1", "run the tests ", true));
        hub.read_with(cx, |v, _| assert_eq!(v.lines, []));
        assert!(spoken.borrow().contains(&VoiceEvent::Spoken {
            session: "s1".into(),
            role: "user".into(),
            text: "run the tests".into(),
        }));
        frame(cx, &hub, VoiceFrame::Level { mic: 0., out: 0.5 });
        hub.read_with(cx, |v, _| assert_eq!(v.word(), "Speaking"));
        let error = VoiceState {
            status: VOICE_ERROR.into(),
            error: "microphone access denied".into(),
            machine: "air".into(),
            session: "s1".into(),
            ..VoiceState::default()
        };
        frame(cx, &hub, VoiceFrame::State(error));
        hub.read_with(cx, |v, _| {
            assert!(!v.speaking && v.lines.is_empty());
            let problem = v.problem_on("air", "s1").expect("a problem");
            assert!(problem.text.contains("Microphone"));
        });
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(friendly("audio: microphone permission denied").contains("System Settings"));
        assert!(friendly("realtime: 401 unauthorized").contains("codex login"));
        assert_eq!(friendly("connection reset"), "Connection reset");
        assert_eq!(friendly(" "), "Voice stopped");
    }

    #[test]
    fn speech_fills_the_meter_and_noise_does_not() {
        assert_eq!(loudness(0.), 0.);
        assert_eq!(loudness(0.002), 0.);
        let speech = loudness(0.1);
        assert!((0.7..0.8).contains(&speech), "{speech}");
        assert_eq!(loudness(1.), 1.);
    }
}
