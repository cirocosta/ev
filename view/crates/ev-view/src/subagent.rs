//! The child sessions of subagent calls, followed while the parent's
//! transcript shows them in place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{Entry, Item, TYPE_LIVE, TYPE_STATUS, ToolCallItem, Transcript};
use gpui::{Context, Task};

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
}

/// The child session of one subagent call.
pub struct Child {
    pub machine: String,
    pub session: String,
    pub transcript: Transcript,
    activity: String,
    state: State,
    follow: Option<Task<()>>,
}

impl Child {
    pub fn new(machine: String, session: String) -> Self {
        Self {
            machine,
            session,
            transcript: Transcript::default(),
            activity: String::new(),
            state: State::Unlisted,
            follow: None,
        }
    }

    /// Whether the child waits for a client to follow it with.
    pub fn waiting(&self) -> bool {
        self.follow.is_none()
    }

    /// Follows the child with `client`, handing what arrives to the
    /// parent's view under `call`. Dropping the child stops the follow.
    pub fn start(&mut self, call: (usize, usize), client: Client, cx: &mut Context<SessionView>) {
        let rx = feed::follow(client, self.session.clone());
        self.state = State::Connecting;
        self.follow = Some(cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if this
                    .update(cx, |view, cx| view.child_changed(call, batch, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    /// Applies what the follow reported; true when the transcript was
    /// replaced from the start.
    pub fn apply(&mut self, batch: Vec<Followed>) -> bool {
        let mut reset = false;
        for message in batch {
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
                Followed::Signal(Signal::Event(e)) => match e.kind.as_str() {
                    TYPE_STATUS => self.activity = e.status.map(|s| s.activity).unwrap_or_default(),
                    TYPE_LIVE => self.activity = e.live.unwrap_or_default().status.activity,
                    _ => self.transcript.push(&e),
                },
                Followed::Ended(why) => self.state = State::Ended(why),
            }
        }
        reset
    }

    /// What the child is doing, in a few words, while it runs: the call
    /// it waits on, or what its server says.
    pub fn live(&self) -> Option<(String, String)> {
        self.transcript.state.turn.as_ref()?;
        if let Some(call) = running_call(&self.transcript) {
            return Some((
                tools::verb(&call.call.name).to_string(),
                tools::hint(&call.call),
            ));
        }
        (!self.activity.is_empty()).then(|| (self.activity.clone(), String::new()))
    }

    /// What shows while the child has no steps to show.
    pub fn status(&self) -> String {
        match &self.state {
            State::Unlisted => format!("Waiting for {} to be listed", self.machine),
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
