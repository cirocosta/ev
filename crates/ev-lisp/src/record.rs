//! Records what a host answered and answers a later run from the record.
//!
//! A run's only outside inputs are its host's replies, so a program run
//! against a recording repeats the first run exactly, without its effects.
//! A debugger replays one from the start to step backward.
//!
//! A recording is JSON Lines: a version line, then one line per host
//! interaction in order, written as each one finishes, so a run that dies
//! still leaves what it read.

use super::{Data, DeferredCall, Host, Reply, ResolvedReply};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::rc::Rc;

const VERSION: u32 = 1;

/// One line of a recording. A request (`call`, `try_call` or `resolve`)
/// comes with its outcome: `reply` or `replies`, a `failed` try the program
/// may continue past, or the `error` that stopped it.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recording: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call: Option<Named>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    try_call: Option<Named>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolve: Option<Vec<DeferredCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replies: Option<Vec<ResolvedReply>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Line {
    fn requests(&self) -> usize {
        usize::from(self.call.is_some())
            + usize::from(self.try_call.is_some())
            + usize::from(self.resolve.is_some())
    }

    fn outcomes(&self) -> usize {
        usize::from(self.reply.is_some())
            + usize::from(self.replies.is_some())
            + usize::from(self.failed.is_some())
            + usize::from(self.error.is_some())
    }

    /// An event holds one request and one outcome that request can have.
    fn check(&self) -> Result<(), &'static str> {
        if self.recording.is_some() {
            return Err("only the first line names the version");
        }
        if self.requests() != 1 || self.outcomes() != 1 {
            return Err("expected one request and one outcome");
        }
        let stopped = self.error.is_some();
        if self.call.is_some() && !(stopped || self.reply.is_some()) {
            return Err("a call ends in reply or error");
        }
        if self.try_call.is_some() && self.replies.is_some() {
            return Err("a try_call ends in reply, failed or error");
        }
        if self.resolve.is_some() && !(stopped || self.replies.is_some()) {
            return Err("a resolve ends in replies or error");
        }
        Ok(())
    }
}

/// A call's name and its arguments, exactly as the program encoded them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
    arguments: String,
}

/// Passes a run's calls to a host and writes each outcome to `out`.
pub struct Recorder<'a, W> {
    host: &'a mut dyn Host,
    out: W,
}

impl<'a, W: Write> Recorder<'a, W> {
    pub fn new(host: &'a mut dyn Host, mut out: W) -> std::io::Result<Self> {
        writeln!(out, "{{\"recording\":{VERSION}}}")?;
        Ok(Self { host, out })
    }

    /// A reply the recording lost or would read back changed must not reach
    /// the program: a rerun would then differ from this run without saying so.
    fn write(&mut self, line: &Line) -> Result<(), String> {
        let replies = line
            .replies
            .iter()
            .flatten()
            .map(|resolved| &resolved.reply);
        for reply in line.reply.iter().chain(replies) {
            if let Data::Value(value) = &reply.data
                && let Some(key) = reserved(value)
            {
                return Err(format!(
                    "the reply cannot be recorded: an object in its data has the key {key}, which serde_json reads back as another value; run the program without a recording"
                ));
            }
        }
        serde_json::to_writer(&mut self.out, line)
            .map_err(std::io::Error::from)
            .and_then(|()| self.out.write_all(b"\n"))
            .and_then(|()| self.out.flush())
            .map_err(|error| format!("the recording could not be written: {error}"))
    }
}

impl<W: Write> Host for Recorder<'_, W> {
    fn call(&mut self, name: &str, arguments: &str) -> Result<Reply, String> {
        let outcome = self.host.call(name, arguments);
        let mut line = Line {
            call: Some(named(name, arguments)),
            ..Line::default()
        };
        match &outcome {
            Ok(reply) => line.reply = Some(reply.clone()),
            Err(error) => line.error = Some(error.clone()),
        }
        self.write(&line)?;
        outcome
    }

    fn try_call(&mut self, name: &str, arguments: &str) -> Result<Result<Reply, String>, String> {
        let outcome = self.host.try_call(name, arguments);
        let mut line = Line {
            try_call: Some(named(name, arguments)),
            ..Line::default()
        };
        match &outcome {
            Ok(Ok(reply)) => line.reply = Some(reply.clone()),
            Ok(Err(failure)) => line.failed = Some(failure.clone()),
            Err(error) => line.error = Some(error.clone()),
        }
        self.write(&line)?;
        outcome
    }

    fn resolve(
        &mut self,
        calls: &[DeferredCall],
        max_reply_bytes: usize,
    ) -> Result<Vec<ResolvedReply>, String> {
        let outcome = self.host.resolve(calls, max_reply_bytes);
        let mut line = Line {
            resolve: Some(calls.to_vec()),
            ..Line::default()
        };
        match &outcome {
            Ok(replies) => line.replies = Some(replies.clone()),
            Err(error) => line.error = Some(error.clone()),
        }
        self.write(&line)?;
        outcome
    }

    fn can_defer(&mut self, name: &str) -> Result<bool, String> {
        self.host.can_defer(name)
    }
}

/// A key that `serde_json` keeps for itself. It reads an object that starts
/// with one back from text as a number or as other JSON, not as the object.
fn reserved(value: &serde_json::Value) -> Option<&'static str> {
    const KEYS: [&str; 2] = [
        "$serde_json::private::Number",
        "$serde_json::private::RawValue",
    ];
    match value {
        serde_json::Value::Array(items) => items.iter().find_map(reserved),
        serde_json::Value::Object(fields) => KEYS
            .into_iter()
            .find(|key| fields.contains_key(*key))
            .or_else(|| fields.values().find_map(reserved)),
        _ => None,
    }
}

fn named(name: &str, arguments: &str) -> Named {
    Named {
        name: name.into(),
        arguments: arguments.into(),
    }
}

/// Answers a run from a recording. A request the recording does not hold
/// next stops the program, whatever form made it: the program or its limits
/// changed since the recording, and no recorded reply belongs to it.
#[derive(Debug, Clone)]
pub struct Replay {
    lines: Rc<[Line]>,
    next: usize,
    diverged: bool,
}

impl Replay {
    /// A recording with no calls, for a program that makes none.
    pub fn empty() -> Self {
        Self {
            lines: Rc::from(Vec::new()),
            next: 0,
            diverged: false,
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut rows = text
            .lines()
            .enumerate()
            .filter(|(_, row)| !row.trim().is_empty());
        // the first line is the version and nothing else: an event on it
        // would be lost.
        let header = rows
            .next()
            .and_then(|(_, row)| serde_json::from_str::<Line>(row).ok())
            .filter(|line| line.requests() + line.outcomes() == 0)
            .and_then(|line| line.recording);
        if header != Some(VERSION) {
            return Err(format!(
                "not a recording: its first line must be {{\"recording\":{VERSION}}}"
            ));
        }
        let mut lines = Vec::new();
        for (number, row) in rows {
            let line: Line = serde_json::from_str(row)
                .map_err(|error| format!("recording line {}: {error}", number + 1))?;
            line.check()
                .map_err(|error| format!("recording line {}: {error}", number + 1))?;
            lines.push(line);
        }
        Ok(Self {
            lines: lines.into(),
            next: 0,
            diverged: false,
        })
    }

    /// The same recording, read from its start.
    #[must_use]
    pub fn rewound(&self) -> Self {
        Self {
            lines: Rc::clone(&self.lines),
            next: 0,
            diverged: false,
        }
    }

    /// Events the run has not asked for yet. A run that ends and leaves any
    /// did not follow the recording.
    pub fn unused(&self) -> usize {
        self.lines.len() - self.next
    }

    /// Whether the run asked for something the recording did not hold next,
    /// which stopped it with an error that says so.
    pub fn diverged(&self) -> bool {
        self.diverged
    }

    /// The next event, when it holds the request the program made.
    fn expect(&mut self, made: &str, matches: impl Fn(&Line) -> bool) -> Result<Line, String> {
        let position = self.next + 1;
        let Some(line) = self.lines.get(self.next) else {
            self.diverged = true;
            return Err(format!(
                "the recording ends after {} events, but the program made {made}; record it again",
                self.lines.len()
            ));
        };
        if !matches(line) {
            self.diverged = true;
            return Err(format!(
                "the recording diverges at event {position}: the program made {made}, but the recording has {}; record it again",
                describe(line)
            ));
        }
        self.next += 1;
        Ok(line.clone())
    }
}

/// A request in one line, cut to stay readable.
fn brief(kind: &str, name: &str, arguments: &str) -> String {
    let end = arguments.floor_char_boundary(200);
    let cut = if end < arguments.len() { "..." } else { "" };
    format!("{kind} {name} {}{cut}", &arguments[..end])
}

fn describe(line: &Line) -> String {
    match (&line.call, &line.try_call, &line.resolve) {
        (Some(call), _, _) => brief("call", &call.name, &call.arguments),
        (_, Some(call), _) => brief("try-call", &call.name, &call.arguments),
        (_, _, Some(calls)) => format!("resolve of {} recipes", calls.len()),
        _ => "no request".into(),
    }
}

fn malformed<T>() -> Result<T, String> {
    Err("the recording holds an outcome its request cannot have".into())
}

impl Host for Replay {
    fn call(&mut self, name: &str, arguments: &str) -> Result<Reply, String> {
        let wanted = named(name, arguments);
        let line = self.expect(&brief("call", name, arguments), |line| {
            line.call.as_ref() == Some(&wanted)
        })?;
        match (line.reply, line.error) {
            (Some(reply), _) => Ok(reply),
            (_, Some(error)) => Err(error),
            _ => malformed(),
        }
    }

    fn try_call(&mut self, name: &str, arguments: &str) -> Result<Result<Reply, String>, String> {
        let wanted = named(name, arguments);
        let line = self.expect(&brief("try-call", name, arguments), |line| {
            line.try_call.as_ref() == Some(&wanted)
        })?;
        match (line.reply, line.failed, line.error) {
            (Some(reply), _, _) => Ok(Ok(reply)),
            (_, Some(failure), _) => Ok(Err(failure)),
            (_, _, Some(error)) => Err(error),
            _ => malformed(),
        }
    }

    fn resolve(
        &mut self,
        calls: &[DeferredCall],
        _max_reply_bytes: usize,
    ) -> Result<Vec<ResolvedReply>, String> {
        let made = format!("resolve of {} recipes", calls.len());
        let line = self.expect(&made, |line| {
            line.resolve.as_ref().is_some_and(|recorded| {
                recorded.len() == calls.len()
                    && recorded.iter().zip(calls).all(|(a, b)| {
                        a.recipe == b.recipe && a.name == b.name && a.arguments == b.arguments
                    })
            })
        })?;
        match (line.replies, line.error) {
            (Some(replies), _) => Ok(replies),
            (_, Some(error)) => Err(error),
            _ => malformed(),
        }
    }

    /// A replay runs no read, so it has none to refuse.
    fn can_defer(&mut self, _name: &str) -> Result<bool, String> {
        Ok(true)
    }
}
