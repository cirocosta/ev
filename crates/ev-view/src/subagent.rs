//! The child sessions of subagent calls, followed while the parent's
//! transcript shows them in place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ev_client::{Client, Signal};
use ev_gui::{Context, Task};
use ev_protocol::{Entry, Item, TYPE_LIVE, TYPE_STATUS, ToolCallItem, Transcript};

use crate::feed::{self, Followed};
use crate::session::SessionView;
use crate::tools;

/// The clients of the machines the window lists, by machine name.
pub type Clients = Rc<RefCell<HashMap<String, Client>>>;

/// How the follow of a child goes.
#[derive(Debug, Clone, PartialEq)]
enum State {
    Connecting,
    Live,
    Lost(String),
    Ended(Option<String>),
    /// The window lists no server of the child's machine yet.
    Unlisted,
    /// The child's server does not know the session yet; it is followed
    /// again shortly.
    Missing,
}

/// The child session of one subagent call.
pub struct Child {
    pub machine: String,
    pub session: String,
    pub transcript: Transcript,
    activity: String,
    state: State,
    follow: Option<Task<()>>,
    endpoint: Option<ev_client::Endpoint>,
    /// When to follow again a child its server did not know yet: a
    /// delegated call can show before the child session exists.
    retry_at: Option<Instant>,
}

/// What applying a child's batch writes; it can fold a long first replay
/// away from the drawing thread.
pub struct Fold {
    transcript: Transcript,
    activity: String,
    state: State,
    retry_at: Option<Instant>,
}

impl Fold {
    /// Applies what the follow reported; true when the transcript was
    /// replaced from the start.
    pub fn apply(&mut self, batch: Vec<Followed>) -> bool {
        let mut reset = false;
        for message in Followed::flatten(batch) {
            match message {
                Followed::Signal(Signal::Connected) => self.state = State::Live,
                Followed::Signal(Signal::Lost(why)) => self.state = State::Lost(why),
                Followed::Signal(Signal::Reset) => {
                    self.transcript = Transcript::default();
                    reset = true;
                }
                Followed::Signal(Signal::Unreadable(seq, why)) => {
                    self.transcript.unreadable(seq, why);
                }
                // the feed keeps keep-alives to itself.
                Followed::Signal(Signal::KeepAlive) => {}
                Followed::Signal(Signal::Event(e)) => match e.kind.as_str() {
                    TYPE_STATUS => self.activity = e.status.map(|s| s.activity).unwrap_or_default(),
                    TYPE_LIVE => self.activity = e.live.unwrap_or_default().status.activity,
                    _ => self.transcript.push_owned(e),
                },
                Followed::Ended(Some(why)) if why.ends_with("(404)") => {
                    self.retry_at = Some(Instant::now() + RETRY_AFTER);
                    self.state = State::Missing;
                }
                Followed::Ended(why) => self.state = State::Ended(why),
                Followed::Replay(_) => debug_assert!(false, "replays are spread out"),
            }
        }
        reset
    }
}

/// How many messages a child's first replay needs to fold away from the
/// drawing thread, as a session's does.
const PREFOLD_FROM: usize = 512;

/// How long a follow that found no session waits before trying again.
pub const RETRY_AFTER: Duration = Duration::from_secs(5);

/// The machine a link names; an empty one means the parent's own.
pub(crate) fn linked_machine<'a>(linked: &'a str, parent: &'a str) -> &'a str {
    if linked.is_empty() { parent } else { linked }
}

impl Child {
    #[cfg(test)]
    pub(crate) fn hold_feed_for_test(
        &mut self,
        cx: &mut Context<SessionView>,
    ) -> async_channel::Sender<()> {
        let (tx, rx) = async_channel::unbounded();
        self.follow = Some(cx.spawn(async move |_, _| {
            let _ = rx.recv().await;
        }));
        tx
    }

    pub fn new(machine: String, session: String) -> Self {
        Self {
            machine,
            session,
            transcript: Transcript::default(),
            activity: String::new(),
            state: State::Unlisted,
            follow: None,
            endpoint: None,
            retry_at: None,
        }
    }

    /// Whether the child's server did not know it yet, so it is to be
    /// followed again after `RETRY_AFTER`.
    pub fn missing(&self) -> bool {
        matches!(self.state, State::Missing)
    }

    /// Whether the child waits for a client to follow it with.
    pub fn waiting(&self) -> bool {
        self.follow.is_none() || self.retry_at.is_some_and(|at| Instant::now() >= at)
    }

    pub fn needs_client(&self, client: &Client) -> bool {
        self.waiting() || self.endpoint.as_ref() != Some(client.endpoint())
    }

    /// Follows the child from zero; the caller invalidates its derived cards.
    /// Dropping the old task stops its deliveries before the new replay.
    pub fn start(&mut self, call: (usize, usize), client: Client, cx: &mut Context<SessionView>) {
        self.endpoint = Some(client.endpoint().clone());
        self.transcript = Transcript::default();
        self.activity.clear();
        let rx = feed::follow(client, self.session.clone());
        self.state = State::Connecting;
        self.retry_at = None;
        self.follow = Some(cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                let Ok(taken) =
                    this.update(cx, |view, _| view.take_child_replay(call, batch.len()))
                else {
                    return;
                };
                // a long first replay folds away from the drawing thread;
                // the next batch waits for it here.
                let applied = match taken {
                    Some(mut fold) => {
                        let (fold, reset) = cx
                            .background_executor()
                            .spawn(async move {
                                let reset = fold.apply(batch);
                                (fold, reset)
                            })
                            .await;
                        this.update(cx, |view, cx| view.child_folded(call, fold, reset, cx))
                    }
                    None => this.update(cx, |view, cx| view.child_changed(call, batch, cx)),
                };
                if applied.is_err() {
                    return;
                }
            }
        }));
    }

    /// Applies what the follow reported; true when the transcript was
    /// replaced from the start.
    pub fn apply(&mut self, batch: Vec<Followed>) -> bool {
        let mut fold = self.take_fold();
        let reset = fold.apply(batch);
        self.put_fold(fold);
        reset
    }

    /// What applying a batch writes, for a long first replay to fold away
    /// from the drawing thread; `None` once anything reached the transcript.
    pub fn take_replay(&mut self, messages: usize) -> Option<Fold> {
        let unfolded = self.transcript.state.last_seq == 0 && self.transcript.entries.is_empty();
        (unfolded && messages >= PREFOLD_FROM).then(|| self.take_fold())
    }

    fn take_fold(&mut self) -> Fold {
        Fold {
            transcript: std::mem::take(&mut self.transcript),
            activity: std::mem::take(&mut self.activity),
            state: self.state.clone(),
            retry_at: self.retry_at,
        }
    }

    pub fn put_fold(&mut self, fold: Fold) {
        self.transcript = fold.transcript;
        self.activity = fold.activity;
        self.state = fold.state;
        self.retry_at = fold.retry_at;
    }

    /// What the child is doing, in a few words, while it runs: the call
    /// it waits on, or what its server says.
    pub fn live(&self) -> Option<(String, String)> {
        self.transcript.state.turn.as_ref()?;
        if let Some(call) = running_call(&self.transcript) {
            return Some((
                tools::verb(&call.call.name).to_string(),
                tools::display_hint_in(call, &self.transcript.state.session.cwd),
            ));
        }
        (!self.activity.is_empty()).then(|| (self.activity.clone(), String::new()))
    }

    /// The connection label and whether session details are only last known.
    pub(crate) fn connection_status(&self) -> Option<(&'static str, bool)> {
        match &self.state {
            State::Unlisted => Some(("Not connected", false)),
            State::Missing => Some(("Starting", false)),
            State::Connecting => Some(("Connecting", false)),
            State::Lost(_) => Some(("Reconnecting", true)),
            State::Ended(Some(_)) => Some(("Disconnected", true)),
            State::Live | State::Ended(None) => None,
        }
    }

    /// What shows while the child has no steps to show.
    pub fn status(&self) -> String {
        match &self.state {
            State::Unlisted => format!("Waiting for {} to be listed", self.machine),
            State::Missing => format!("Waiting for the session to start on {}", self.machine),
            State::Connecting => "Connecting".into(),
            State::Lost(why) => format!("Reconnecting: {why}"),
            State::Ended(Some(why)) => format!("Could not follow: {why}"),
            State::Live | State::Ended(None) if self.transcript.state.turn.is_some() => {
                "Starting".into()
            }
            State::Live | State::Ended(None) => "No steps".into(),
        }
    }
}

/// The last call of the child's running turn that has no result yet.
fn running_call(t: &Transcript) -> Option<&ToolCallItem> {
    let Some(Entry::Turn(turn)) = t.entries.last() else {
        return None;
    };
    turn.items.iter().rev().find_map(|item| match item {
        Item::Tool(tool) if tool.result.is_none() => Some(tool),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(copies: usize) -> Vec<Followed> {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/subagent.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let recorded: Vec<ev_protocol::Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut batch = vec![Followed::Signal(Signal::Connected)];
        let mut seq = 0;
        for _ in 0..copies {
            for e in &recorded {
                seq += 1;
                let mut copy = e.clone();
                copy.seq = seq;
                batch.push(Followed::Signal(Signal::Event(Box::new(copy))));
            }
        }
        batch
    }

    #[test]
    fn only_a_long_first_replay_folds_away() {
        let mut child = Child::new("xps".into(), "abc".into());
        assert!(child.take_replay(PREFOLD_FROM - 1).is_none());
        child.apply(replay(1));
        assert!(child.take_replay(PREFOLD_FROM).is_none(), "folded already");
    }

    #[test]
    fn a_replay_folded_away_ends_as_one_applied_here() {
        let copies = PREFOLD_FROM / 10 + 1;
        let mut here = Child::new("xps".into(), "abc".into());
        let here_reset = here.apply(replay(copies));
        let mut away = Child::new("xps".into(), "abc".into());
        let batch = replay(copies);
        let mut fold = away
            .take_replay(batch.len())
            .expect("long enough to fold away");
        assert_eq!(away.transcript.entries.len(), 0);
        let away_reset = fold.apply(batch);
        away.put_fold(fold);
        assert_eq!(here_reset, away_reset);
        assert_eq!(here.transcript, away.transcript);
        assert_ne!(here.transcript.entries.len(), 0);
        assert_eq!(here.state, away.state);
        assert_eq!(here.activity, away.activity);
    }

    #[test]
    fn a_child_not_made_yet_is_followed_again() {
        let mut child = Child::new("xps".into(), "abc".into());
        child.apply(vec![Followed::Ended(Some("no such session (404)".into()))]);
        assert!(child.missing());
        assert!(
            child.status().contains("start on xps"),
            "{}",
            child.status()
        );
        // not right away: after a short wait.
        assert!(child.retry_at.is_some_and(|at| at > Instant::now()));
        child.retry_at = Some(Instant::now());
        assert!(child.waiting());
    }

    #[test]
    fn other_ends_stay_ended() {
        let mut child = Child::new("xps".into(), "abc".into());
        child.apply(vec![Followed::Ended(Some("refused (409)".into()))]);
        assert!(!child.missing());
        assert!(child.status().starts_with("Could not follow"));
    }
}
