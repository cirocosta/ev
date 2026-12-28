//! Script-facing control of a single server-owned turn.

use std::{io::Write, ops::ControlFlow, sync::mpsc, time::Duration};

use ev_client::{Client, SessionInfo, Signal};
use ev_protocol::{Event, Question, State, TURN_DONE, TYPE_CLOSE, TYPE_LIVE};

use super::{
    App, release, resume_command, retired_input, session_command, session_incarnation, unfinished,
};
use crate::{Error, Result, args::Args, selection::single_line, terminal, turn::Outcome};

pub(super) fn detached(args: &Args, session: &str, turn: &str) -> Result<()> {
    if args.flag("json") {
        print_json(&serde_json::json!({"session":session,"turn":turn}))
    } else {
        writeln!(std::io::stdout(), "{session}")?;
        Ok(())
    }
}

pub(super) fn print_json(value: &impl serde::Serialize) -> Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    Ok(())
}

fn reference<'a>(args: &'a Args, verb: &str) -> Result<&'a str> {
    match args.words.as_slice() {
        [reference] => Ok(reference),
        _ => Err(Error::Usage(format!(
            "{verb} requires one session ID, prefix, or last"
        ))),
    }
}

pub(super) fn wait(input: &[String]) -> Result<()> {
    let mut args = Args::plain(input, &["remote", "turn", "timeout"], &["json"])?;
    let reference = reference(&args, "wait")?;
    if args.has("turn") && args.get("turn").trim().is_empty() {
        return Err(Error::Usage("--turn requires a nonempty turn ID".into()));
    }
    let timeout = args
        .has("timeout")
        .then(|| parse_timeout(args.get("timeout")))
        .transpose()?;
    let (client, session, remote) = App::find()?.locate_to_read(&args, reference)?;
    args.set_remote(remote);
    let target = if args.has("turn") {
        Some(args.get("turn"))
    } else {
        (!session.turn.is_empty()).then_some(session.turn.as_str())
    };
    let mut wait = TurnWait::new(&session, target, false);
    let followed = wait.follow(&client, timeout);
    let resume = resume_command(&args, &session.id);
    let result = match followed {
        Ok(Some(Completion::Ended(end))) => {
            if end.status == TURN_DONE {
                Ok(())
            } else {
                Err(unfinished(&end, false, &resume))
            }
        }
        Ok(Some(Completion::Question(question))) => {
            let text = question_text(&question);
            wait.current.question = Some(question);
            Err(Error::Turn(
                "question".into(),
                format!(
                    "session {} is waiting for an answer: {text}; {resume} to answer",
                    session.id
                ),
            ))
        }
        Ok(None) => {
            let retry = wait.target.as_ref().map_or_else(
                || session_command("wait", &args, &session.id),
                |turn| {
                    session_command(
                        &format!("wait --turn {}", ev_remote::ssh::shell_quote(turn)),
                        &args,
                        &session.id,
                    )
                },
            );
            Err(Error::Turn(
                "timeout".into(),
                format!(
                    "session {}: timed out; the turn is still running or queued; retry with {retry}",
                    session.id
                ),
            ))
        }
        Err(error) => {
            let inspect = session_command("sessions --json", &args, &session.id);
            let status = match &error {
                Error::Turn(status, _) => status.as_str(),
                _ => "failed",
            };
            Err(Error::Turn(
                status.into(),
                format!(
                    "session {}: {error}; {inspect} shows its status",
                    session.id
                ),
            ))
        }
    };
    let mut outcome = wait.current;
    if let Err(Error::Turn(reason, error)) = &result {
        if let Some(turn) = &wait.target {
            outcome.name_turn(turn);
        }
        outcome.fail(reason, error.clone());
    }
    if args.flag("json") {
        print_json(&outcome)?;
    } else if let Some(answer) = outcome.printed() {
        writeln!(std::io::stdout(), "{answer}")?;
    }
    match result {
        Err(Error::Turn(status, message)) if matches!(status.as_str(), "question" | "timeout") => {
            say!("ev: {message}");
            Err(Error::Child(if status == "question" { 4 } else { 5 }))
        }
        result => result,
    }
}

fn parse_timeout(value: &str) -> Result<Duration> {
    value
        .parse::<f64>()
        .ok()
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| Error::Usage("--timeout requires a positive number of seconds".into()))
}

fn question_text(question: &Question) -> String {
    question
        .questions
        .iter()
        .map(|query| {
            let options = query
                .options
                .iter()
                .map(|option| single_line(&option.title))
                .collect::<Vec<_>>()
                .join(", ");
            let text = single_line(&query.question);
            if options.is_empty() {
                text
            } else {
                format!("{text} ({options})")
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub(super) fn interrupt(input: &[String]) -> Result<()> {
    let mut args = Args::plain(input, &["remote"], &["json"])?;
    let reference = reference(&args, "interrupt")?;
    let (client, session, remote) = App::find()?.locate_to_read(&args, reference)?;
    args.set_remote(remote);
    let mut result = serde_json::json!({"session":session.id,"status":"idle"});
    let mut message = format!("session {}: no turn was running", session.id);
    if !session.turn.is_empty() {
        let status_command = session_command("sessions --json", &args, &session.id);
        let failed = |error: Error| {
            Error::Message(format!(
                "session {}: {error}; {status_command} shows its status",
                session.id
            ))
        };
        let expected = session_incarnation(&session).map_err(failed)?;
        let requested = client.interrupt_guarded(&session.id, &session.turn, expected, true);
        // The turn can end between lookup and the guarded request. Never
        // retarget its successor. Only a conflict can mean it already ended.
        let acquired = match requested {
            Ok(()) => true,
            Err(ev_client::Error::Refused {
                status: 409,
                reason: None,
                ..
            }) => false,
            Err(error) => return Err(failed(error.into())),
        };
        let mut wait = TurnWait::new(&session, Some(&session.turn), true);
        let completion = wait.follow(&client, None);
        if acquired {
            release(&client, &session);
        }
        let Some(Completion::Ended(end)) = completion.map_err(failed)? else {
            return Err(failed(Error::Message("no turn end was observed".into())));
        };
        result = serde_json::json!({"session":session.id,"turn":end.id,"status":end.status});
        message = format!("session {}: {}", session.id, terminal::turn_outcome(&end));
    }
    if args.flag("json") {
        print_json(&result)
    } else {
        writeln!(std::io::stdout(), "ev: {message}")?;
        Ok(())
    }
}

enum Completion {
    Ended(ev_protocol::TurnEnd),
    Question(Question),
}

/// Replay once and follow the same stream. At the end of replay, select
/// the active turn (or the last end), and only then report pending questions.
struct TurnWait<'a> {
    session: &'a SessionInfo,
    state: State,
    current: Outcome,
    last: Option<(Outcome, ev_protocol::TurnEnd)>,
    target: Option<String>,
    live: bool,
    last_retry: Option<String>,
    interrupt: bool,
}

impl<'a> TurnWait<'a> {
    fn new(session: &'a SessionInfo, target: Option<&str>, interrupt: bool) -> Self {
        Self {
            session,
            state: State::default(),
            current: Outcome::new(&session.id),
            last: None,
            target: target.map(str::to_owned),
            live: false,
            last_retry: None,
            interrupt,
        }
    }

    fn follow(&mut self, client: &Client, timeout: Option<Duration>) -> Result<Option<Completion>> {
        let stop = ev_client::Stop::new();
        let (finished, done) = mpsc::channel::<()>();
        let timer = timeout.map(|timeout| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                if done.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
                    stop.stop();
                }
            })
        });
        let mut completed = None;
        let result = client.follow_until(&self.session.id, 0, &stop, |signal| {
            match self.step(signal) {
                Ok(None) => ControlFlow::Continue(()),
                result => {
                    completed = Some(result);
                    ControlFlow::Break(())
                }
            }
        });
        drop(finished);
        if let Some(timer) = timer {
            let _ = timer.join();
        }
        result?;
        completed.unwrap_or_else(|| {
            if stop.is_stopped() {
                Ok(None)
            } else {
                Err(Error::Message(
                    "session closed before the turn ended".into(),
                ))
            }
        })
    }

    fn step(&mut self, signal: Signal) -> Result<Option<Completion>> {
        match signal {
            Signal::Reset => {
                self.state = State::default();
                self.current = Outcome::new(&self.session.id);
                self.last = None;
                self.live = false;
            }
            Signal::Unreadable(seq, why) => {
                return Err(Error::Message(format!("cannot read event {seq}: {why}")));
            }
            Signal::Event(event) => return self.event(&event),
            _ => {}
        }
        Ok(None)
    }

    fn event(&mut self, event: &Event) -> Result<Option<Completion>> {
        let selected =
            self.state.turn.is_some() && (self.target.is_none() || self.target == self.state.turn);
        if event.persisted() {
            self.state
                .apply(event)
                .map_err(|error| Error::Message(error.to_string()))?;
            if event.session.is_some()
                && self.session.incarnation.is_some()
                && self.state.session.incarnation != self.session.incarnation
            {
                return Err(Error::Message("session incarnation changed".into()));
            }
        }
        if event.turn_start.is_some() {
            self.current = Outcome::new(&self.session.id);
        }
        if selected {
            self.current.record(event);
            if let Some(end) = event.turn_end.as_deref() {
                if self.target.is_some() {
                    return Ok(Some(Completion::Ended(end.clone())));
                }
                self.last = Some((
                    std::mem::replace(&mut self.current, Outcome::new(&self.session.id)),
                    end.clone(),
                ));
            }
        }
        if let Some(discard) = &event.discard
            && self.target.as_deref() == Some(discard.input.as_str())
        {
            return Err(retired_input(&self.state, &discard.input));
        }
        // a closed journal ends the follow at close, before any live frame.
        if event.kind == TYPE_LIVE || event.kind == TYPE_CLOSE && !self.live {
            if self.target.is_none() {
                self.target = self.state.turn.clone();
                if self.target.is_none() {
                    if let Some((outcome, end)) = self.last.take() {
                        self.current = outcome;
                        return Ok(Some(Completion::Ended(end)));
                    }
                    return Err(Error::Message("no turn has ended".into()));
                }
            }
            let target = self.target.as_deref().unwrap_or_default();
            if self.state.turn.as_deref() != Some(target)
                && !self.state.queue().iter().any(|input| input.id == target)
            {
                return Err(Error::Message(format!("no such turn {target}")));
            }
        }
        if event.kind == TYPE_CLOSE {
            return Err(Error::Message(
                "session closed before the turn ended".into(),
            ));
        }
        if event.kind == TYPE_LIVE {
            self.live = true;
            if !self.interrupt && self.target == self.state.turn {
                crate::turn::report_retry(event, &mut self.last_retry);
            }
        }
        if self.live
            && !self.interrupt
            && self.target.is_some()
            && self.target == self.state.turn
            && let Some(question) = &self.state.question
        {
            return Ok(Some(Completion::Question(question.clone())));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_handoff_consumes_the_input_and_names_the_worker_turn() {
        let session = serde_json::from_value(json!({
            "id":"abc", "cwd":"/", "updated":"2026-10-31T00:00:00Z", "status":"idle"
        }))
        .unwrap();
        for (source, compact, reason, expected) in [
            (
                "human_shell",
                false,
                ev_protocol::HUMAN_SHELL_CONSUMED,
                "consumed",
            ),
            ("", true, ev_protocol::COMPACT_REQUESTED, "consumed"),
            (
                "human_shell",
                false,
                ev_protocol::HUMAN_SHELL_UNSTARTED,
                "discarded",
            ),
            ("", false, ev_protocol::HUMAN_SHELL_CONSUMED, "discarded"),
        ] {
            let mut wait = TurnWait::new(&session, Some("request"), false);
            let text = if compact { "" } else { "command" };
            let records = [
                json!({"type":"session","session":{"id":"abc","cwd":"/"}}),
                json!({"type":"input","input":{"id":"request","mode":"queue",
                    "text":text,"from":source,"compact":compact}}),
                json!({"type":"turn.start","turn_start":{"id":"worker","human_shell":source=="human_shell"}}),
                json!({"type":"discard","discard":{"input":"request","reason":reason}}),
            ];
            for (index, mut record) in records.into_iter().enumerate() {
                record["time"] = json!("2026-10-31T00:00:00Z");
                record["seq"] = json!(index + 1);
                let result = wait.event(&serde_json::from_value(record).unwrap());
                if index < 3 {
                    assert!(result.unwrap().is_none());
                    continue;
                }
                let Err(Error::Turn(status, message)) = result else {
                    panic!("missing handoff status for {source} {reason}");
                };
                assert_eq!(status, expected);
                assert_eq!(message.contains("--turn 'worker'"), expected == "consumed");
            }
        }
    }

    #[test]
    fn a_wait_for_an_accepted_input_ignores_the_previous_turn() {
        let session = serde_json::from_value(json!({
            "id":"abc", "incarnation":"original", "cwd":"/", "updated":"2026-10-31T00:00:00Z", "status":"idle"
        })).unwrap();
        let mut wait = TurnWait::new(&session, Some("queued"), false);
        let records = [
            json!({"type":"session","session":{"id":"abc","cwd":"/","incarnation":"original"}}),
            json!({"type":"turn.start","turn_start":{"id":"previous"}}),
            json!({"type":"message","message":{"role":"assistant","text":"previous answer"}}),
            json!({"type":"turn.end","turn_end":{"id":"previous","status":"done"}}),
            json!({"type":"input","input":{"id":"queued","mode":"queue","text":"next"}}),
            json!({"type":"live"}),
            json!({"type":"turn.start","turn_start":{"id":"queued"}}),
            json!({"type":"message","message":{"role":"user","input":"queued","text":"next"}}),
            json!({"type":"message","message":{"role":"assistant","text":"new answer"}}),
            json!({"type":"turn.end","turn_end":{"id":"queued","status":"done"}}),
        ];
        let mut seq = 0;
        for (index, mut record) in records.into_iter().enumerate() {
            record["time"] = json!("2026-10-31T00:00:00Z");
            if record["type"] != TYPE_LIVE {
                seq += 1;
                record["seq"] = json!(seq);
            }
            let completion = wait
                .event(&serde_json::from_value(record).unwrap())
                .unwrap();
            if index == 9 {
                assert!(matches!(completion, Some(Completion::Ended(end)) if end.id == "queued"));
            } else {
                assert!(completion.is_none());
            }
        }
        assert_eq!(wait.current.printed(), Some("new answer"));
    }
}
