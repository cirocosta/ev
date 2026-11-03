//! Submitted lines: approvals, answers, input, and slash commands.
use ev_client::{Client, Create, SessionInfo};
use ev_protocol::{Answer, Change, Decision, GoalChange, Input, Question};

use super::requests::{Failure, Lane};
use super::{Envelope, ForkAttempt, Ui, Update, replies};
use crate::{Error, Result};

const HELP: &str = "Keys: Enter sends and steers; Tab queues; Ctrl-J inserts a newline; Esc interrupts; Up/Down recall input; Ctrl-C clears; Ctrl-D on an empty draft detaches; Ctrl-Z suspends.\nCommands: /new, /resume [ID], /close, /provider [NAME [MODEL]], /model [ID], /effort [LEVEL], /fork [PROMPT], /plan [on|off], /goal OBJECTIVE|pause|resume|clear, /voice [status|mute|unmute|off], /quit, /help\nOmit arguments to /provider, /model, or /effort to show the current setting.";

impl Ui<'_> {
    pub(super) fn submit(&mut self, text: &str, mode: &str) -> Result<()> {
        let input = match self.retry_input.as_ref().filter(|retry| retry.text == text) {
            Some(retry) => retry.clone(),
            None => Input {
                id: ev_client::new_input_id(),
                mode: mode.into(),
                text: text.to_owned(),
                ..Input::default()
            },
        };
        let request = input.clone();
        let failure = Failure::Input(Box::new(input));
        match self.schedule(Lane::Normal, failure, move |client, id| {
            client.submit(&id, &request)?;
            Ok(None)
        }) {
            Ok(()) => {
                self.draft.clear();
                self.remember(text);
            }
            Err(failure) => self.failed(
                &Error::Message("request queue is full; draft kept".into()),
                failure,
            )?,
        }
        Ok(())
    }

    pub(super) fn send_line(&mut self, text: String, mode: &str) -> Result<()> {
        if self.transition {
            return self
                .print("ev: changing sessions; your draft is kept until the target is confirmed");
        }
        if !self.live {
            return self.print("ev: waiting for session replay; draft kept");
        }
        let mut words = text.split_whitespace();
        let command = words.next();
        let local_command = matches!(
            command,
            Some("/model" | "/provider" | "/effort" | "/help" | "/quit" | "/exit")
        ) && words.next().is_none();
        if command == Some("/fork")
            || local_command && self.approval.is_none() && self.question.is_none()
        {
            self.command(&text)?;
            self.draft.clear();
            self.remember(&text);
            return Ok(());
        }
        if self.controller != self.client.id() {
            self.control(move |client, id| {
                client.claim(&id)?;
                Ok(None)
            });
            return self.print("ev: taking control; press Enter again to send the draft");
        }
        if let Some(approval) = self.approval.as_ref().map(|approval| approval.id.clone()) {
            return self.decide_line(approval, text);
        }
        if let Some(question) = self.question.clone() {
            return self.answer_line(&question, text);
        }
        if text.starts_with('/') {
            self.command(&text)?;
            self.draft.clear();
            self.remember(&text);
            Ok(())
        } else {
            self.submit(&text, if self.turn.is_empty() { "queue" } else { mode })
        }
    }

    /// Takes `text` as the decision on the pending approval.
    fn decide_line(&mut self, approval: String, text: String) -> Result<()> {
        let Some(approved) = replies::approval(&text) else {
            return self.print("ev: answer approval with y or n; your draft is kept");
        };
        let decision = Decision {
            approval,
            approved,
            ..Decision::default()
        };
        let failure = Failure::Decision {
            approval: decision.approval.clone(),
            draft: text,
        };
        match self.schedule(Lane::Urgent, failure, move |client, id| {
            client.decide(&id, &decision)?;
            Ok(None)
        }) {
            Ok(()) => self.draft.clear(),
            Err(failure) => self.failed(
                &Error::Message("control queue is full; decision kept".into()),
                failure,
            )?,
        }
        Ok(())
    }

    /// Takes `text` as the reply to the pending question's next part, and
    /// sends the answer once every part has one.
    fn answer_line(&mut self, question: &Question, text: String) -> Result<()> {
        let Some(query) = question.questions.get(self.replies.len()) else {
            return self.print("ev: waiting for the answer acknowledgement; draft kept");
        };
        let reply = match replies::parse(query, &text) {
            Ok(reply) => reply,
            Err(error) => return self.print(&format!("ev: {error}; your draft is kept")),
        };
        let id = question.id.clone();
        let count = question.questions.len();
        self.replies.push(reply);
        self.draft.clear();
        if self.replies.len() < count {
            return self.print_question();
        }
        let answer = Answer {
            question: id.clone(),
            answers: self.replies.clone(),
            ..Answer::default()
        };
        if let Err(failure) = self.schedule(
            Lane::Urgent,
            Failure::Reply {
                question: id,
                draft: text,
            },
            move |client, id| {
                client.answer(&id, &answer)?;
                Ok(None)
            },
        ) {
            self.failed(
                &Error::Message("control queue is full; reply kept".into()),
                failure,
            )?;
        }
        Ok(())
    }

    fn configure(&self, words: &[&str]) -> Result<()> {
        let change = match words {
            [command @ ("/model" | "/effort" | "/provider")] => {
                let (value, unset) = match *command {
                    "/model" => (&self.settings.model, "unknown (not yet known)"),
                    "/effort" => (&self.settings.effort, "provider default"),
                    // an empty recorded provider is the legacy Codex provider.
                    _ => (&self.settings.provider, "codex"),
                };
                let value = if value.is_empty() { unset } else { value };
                return self.print(&format!("ev: {}: {value}", &command[1..]));
            }
            ["/model", model] => Change {
                model: (*model).to_owned(),
                ..Change::default()
            },
            ["/effort", effort] => Change {
                effort: (*effort).to_owned(),
                ..Change::default()
            },
            ["/provider", provider] | ["/provider", provider, _] => Change {
                provider: (*provider).to_owned(),
                model: words.get(2).copied().unwrap_or_default().to_owned(),
                ..Change::default()
            },
            _ => {
                return self
                    .print("ev: usage: /model [ID], /effort [LEVEL], or /provider [NAME [MODEL]]");
            }
        };
        self.action(move |client, id| {
            client.configure(&id, &change)?;
            Ok(None)
        });
        Ok(())
    }

    fn voice(&self, action: &str) {
        if action == "start" && self.voice.here(&self.session.id)
            || action == "status" && self.voice_following
        {
            let _ = self.print(&format!("ev: {}", self.voice.status(&self.session.id)));
            return;
        }
        let paths = self.app.paths.clone();
        let client_id = self.app.client_id.clone();
        let machine = self.args.get("remote").to_owned();
        let session = self.session.id.clone();
        let action = action.to_owned();
        let sender = self.sender.clone();
        let generation = self.generation;
        self.action(move |_, _| {
            let local = paths.local(&client_id, true)?;
            let state: ev_client::VoiceState = match action.as_str() {
                "status" => {
                    serde_json::from_value(local.request_json("GET", "/v1/voice", None)?)?
                }
                "off" | "stop" => local.voice_action(&ev_client::VoiceAction::Stop)?,
                "mute" => local.voice_action(&ev_client::VoiceAction::Mute)?,
                "unmute" => local.voice_action(&ev_client::VoiceAction::Unmute)?,
                "start" => {
                    local.voice_action(&ev_client::VoiceAction::Start { machine, session })?
                }
                other => {
                    return Err(Error::Usage(format!("unknown voice action {other:?}")));
                }
            };
            let _ = sender.send(Envelope {
                generation,
                update: Update::Voice(Box::new(ev_client::VoiceSignal::Frame(
                    ev_client::VoiceFrame::State(state),
                ))),
            });
            let _ = sender.send(Envelope {
                generation,
                update: Update::WatchVoice(local),
            });
            Ok(None)
        });
    }

    fn change_goal(&self, text: &str) {
        let objective = text.trim_start_matches("/goal").trim();
        let change = if matches!(objective, "pause" | "resume" | "clear") {
            GoalChange {
                id: self.goal.clone(),
                action: objective.to_owned(),
                ..GoalChange::default()
            }
        } else {
            GoalChange {
                id: ev_client::new_input_id(),
                action: "set".into(),
                objective: objective.to_owned(),
                ..GoalChange::default()
            }
        };
        self.action(move |client, id| {
            client.goal(&id, &change)?;
            Ok(None)
        });
    }

    fn navigate(
        &mut self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) -> Result<()> {
        match self.schedule(Lane::Normal, Failure::Transition, action) {
            Ok(()) => {
                self.transition = true;
                Ok(())
            }
            Err(failure) => self.failed(
                &Error::Message("request queue is full; session unchanged".into()),
                failure,
            ),
        }
    }

    fn fork(&mut self, text: &str) -> Result<()> {
        if self.last_message == 0 {
            return self.print("ev: wait for a recorded message before creating a fork");
        }
        let seq = self.last_message;
        let text = text.trim_start_matches("/fork").trim().to_owned();
        let attempt = if let Some(attempt) = &self.fork_attempt {
            if attempt.source != self.session.id || attempt.input.text != text {
                return self.print(&format!(
                    "ev: unresolved fork {}: retry /fork with its original prompt from session {}",
                    attempt.target, attempt.source
                ));
            }
            attempt.clone()
        } else {
            ForkAttempt {
                source: self.session.id.clone(),
                target: ev_client::new_input_id(),
                seq,
                input: Input {
                    id: ev_client::new_input_id(),
                    text,
                    mode: ev_protocol::QUEUE.into(),
                    ..Default::default()
                },
            }
        };
        self.fork_attempt = Some(attempt.clone());
        self.transition = true;
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = refused.clone();
        if self
            .schedule(Lane::Normal, Failure::Fork(refused), move |client, _| {
                let fork = client
                    .fork(&attempt.source, &attempt.target, attempt.seq)
                    .inspect_err(|error| {
                        if matches!(error.code(), Some("invalid" | "not_found" | "forbidden")) {
                            flag.store(true, std::sync::atomic::Ordering::Release);
                        }
                    })?;
                if !attempt.input.text.is_empty() {
                    client.claim(&fork.id)?;
                    client.submit(&fork.id, &attempt.input)?;
                }
                Ok(Some(fork))
            })
            .is_err()
        {
            self.transition = false;
            self.print("ev: request queue is full; fork identity retained for retry")?;
        }
        Ok(())
    }

    fn command(&mut self, text: &str) -> Result<()> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        match words.as_slice() {
            ["/help"] => self.print(HELP)?,
            ["/quit" | "/exit"] => self.done = true,
            ["/close"] => {
                let sender = self.sender.clone();
                let generation = self.generation;
                self.navigate(move |client, id| {
                    client.close(&id, &ev_client::Close::default())?;
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Closed,
                    });
                    Ok(None)
                })?;
            }
            ["/new"] => {
                let request = Create {
                    id: ev_client::new_input_id(),
                    cwd: self.session.cwd.clone(),
                    env: self.app.environment(&self.client),
                    provider: self.settings.provider.clone(),
                    model: self.settings.model.clone(),
                    effort: self.settings.effort.clone(),
                    permissions: self.settings.permissions.clone(),
                    ..Create::default()
                };
                self.navigate(move |client, _| Ok(Some(client.create(&request)?)))?;
            }
            ["/resume", prefix] => {
                let app = self.app.clone();
                let args = self.args.clone();
                let prefix = (*prefix).to_owned();
                let sender = self.sender.clone();
                let generation = self.generation;
                self.navigate(move |_, _| {
                    let (client, session, machine) = app.locate(&args, &prefix)?;
                    client.claim(&session.id)?;
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Located(Box::new((client, session, machine))),
                    });
                    Ok(None)
                })?;
            }
            ["/resume"] => {
                let sender = self.sender.clone();
                let generation = self.generation;
                self.action(move |client, _| {
                    let lines = client
                        .list()?
                        .into_iter()
                        .map(|session| {
                            format!(
                                "{}  {}  {}",
                                session.id,
                                session.status,
                                session.display_title()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Print(lines),
                    });
                    Ok(None)
                });
            }
            ["/model" | "/effort" | "/provider", ..] => self.configure(&words)?,
            ["/plan"] | ["/plan", "on" | "off"] => {
                let enabled = words.get(1).map_or(!self.planning, |word| *word == "on");
                self.action(move |client, id| {
                    client.set_planning(&id, enabled)?;
                    Ok(None)
                });
            }
            ["/fork", ..] => self.fork(text)?,
            ["/goal", ..] if words.len() > 1 => self.change_goal(text),
            ["/voice"] | ["/voice", "status" | "mute" | "unmute" | "off" | "stop"] => {
                self.voice(words.get(1).copied().unwrap_or("start"));
            }
            _ => self.print("ev: invalid command; /help lists commands")?,
        }
        Ok(())
    }
}
