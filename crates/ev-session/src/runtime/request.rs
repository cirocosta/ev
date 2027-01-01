//! Builds the request for a model from a session's state.
#[cfg(test)]
use crate::Settings;
use crate::{
    Arc, AtomicBool, Inner, Ordering, Result, Session, SessionError, Value,
    context::RequestMessages, journal::AppendClass, json, lock, text,
};
use ev_protocol::{
    authority::{Conversation, ReplayTarget},
    model::{Message, ToolSpec},
};
use ev_provider::{Provider, ReasoningEffort, Request};
use std::ops::Range;

struct SessionBlobs(std::sync::Weak<Session>);

impl ev_provider::BlobReader for SessionBlobs {
    fn read(&self, reference: &str) -> std::result::Result<Vec<u8>, ev_provider::Error> {
        self.0
            .upgrade()
            .ok_or_else(|| ev_provider::Error::Protocol("session closed".into()))?
            .blob(reference)
            .map_err(|e| ev_provider::Error::Protocol(e.to_string()))
    }

    fn can_reuse(&self, reference: &str) -> bool {
        // the session validates the content hash on every read. a successful
        // read proves both current access and byte equality.
        self.read(reference).is_ok()
    }
}

/// What a request offers the model, which decides the prompt it carries.
#[derive(Clone, Copy)]
pub(super) enum Offer<'a> {
    /// ev's tools.
    Tools(&'a ev_tools::ToolSet),
    /// No tool, as a diagram repair: the native prompt, naming none.
    Nothing,
    /// Claude Code's own tools, under its own system prompt.
    Hosted,
}

/// A request and the journal it was built from.
pub(super) struct Snapshot {
    pub(super) request: Request,
    /// The message records it carries, by index.
    pub(super) records: Range<usize>,
    /// The last event before it.
    pub(super) through: u64,
}

/// The session's goal, as a request's tools and prompt depend on it.
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    None,
    /// Set, but not what the turn works on.
    Set,
    /// What the turn works on.
    Working,
}

/// What a request takes from the session under its lock.
struct Captured {
    /// The session's header, with the instructions its turn is bound to.
    session: Value,
    conversation: Conversation,
    /// The message records `conversation` holds, by index.
    records: Range<usize>,
    repeated: Vec<(Arc<str>, Vec<usize>)>,
    /// A boundary that compaction took out of the conversation.
    notice: Option<String>,
    goal: Goal,
    /// The last event before the request.
    through: u64,
}
impl Captured {
    fn of(owner: &Inner, target: ReplayTarget<'_>) -> Self {
        let state = &owner.state;
        let start = state.conversation_start(target);
        let mut session = state.session.clone();
        if let Some(frozen) = &owner.named_turn_sources {
            session["instructions"] = json!(frozen.instructions);
        }
        let goal = match &state.view.goal {
            Some(goal)
                if goal.status == "working" && Some(&goal.id) == owner.turn_goal.as_ref() =>
            {
                Goal::Working
            }
            Some(goal) if goal.status != "cleared" => Goal::Set,
            _ => Goal::None,
        };
        Self {
            session,
            conversation: state.conversation_records(target),
            records: start..state.message_records.len(),
            repeated: state.repeated_skills(start),
            notice: state.compacted_turn_notice(target).map(str::to_owned),
            goal,
            through: state.last_seq,
        }
    }
}

/// Whether `text` is how the journal records `tool`: the text of its value,
/// whose keys are sorted. Compares as it encodes, so nothing is allocated.
fn records_as(tool: &ToolSpec, text: &str) -> bool {
    #[derive(serde::Serialize)]
    struct Recorded<'a> {
        description: &'a str,
        name: &'a str,
        parameters: &'a Value,
    }
    /// What is left of the text to compare.
    struct Rest<'a>(&'a [u8]);
    impl std::io::Write for Rest<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .strip_prefix(bytes)
                .ok_or(std::io::ErrorKind::InvalidData)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let ToolSpec {
        name,
        description,
        parameters,
    } = tool;
    let mut rest = Rest(text.as_bytes());
    let recorded = Recorded {
        description,
        name,
        parameters,
    };
    serde_json::to_writer(&mut rest, &recorded).is_ok() && rest.0.is_empty()
}

/// `tool`, which updates sessions, for a session that updates only itself.
fn own_update_spec(mut tool: ToolSpec) -> ToolSpec {
    static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
    SPEC.get_or_init(|| {
        if let Some(properties) = Arc::make_mut(&mut tool.parameters)["properties"].as_object_mut() {
            properties.remove("edits");
        }
        tool.description = "Save explicit metadata for this session. Omitted fields remain unchanged. A chat summary request is not authority to save metadata.".into();
        tool
    })
    .clone()
}

fn question_spec() -> ToolSpec {
    ToolSpec {name:"ask".into(),description:"Ask the user one to four focused questions and wait. Options are suggestions; the user can always enter free text.".into(),parameters:json!({"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":4,"items":{"type":"object","properties":{"question":{"type":"string","maxLength":500},"hint":{"type":"string","maxLength":4000},"multiple":{"type":"boolean"},"options":{"type":"array","minItems":2,"maxItems":5,"items":{"type":"object","properties":{"title":{"type":"string","maxLength":100},"description":{"type":"string","maxLength":1000},"recommended":{"type":"boolean"}},"required":["title"]}}},"required":["question","options"]}}},"required":["questions"]}).into()}
}

impl Session {
    /// The request a provider call with `tools` sends. The turn loop makes
    /// its own from what it captured under the lock.
    #[cfg(test)]
    pub(crate) fn request(
        self: &Arc<Self>,
        settings: &Settings,
        tools: &ev_tools::ToolSet,
    ) -> Request {
        self.request_for(settings, Offer::Tools(tools), None)
    }

    /// The request of a call that offers no tool, and the number of message records it used.
    pub(crate) fn request_without_tools(
        self: &Arc<Self>,
        target: ReplayTarget<'_>,
    ) -> (Request, usize) {
        let snapshot = self.request_snapshot(target, Offer::Nothing, None);
        (snapshot.request, snapshot.records.end)
    }

    /// The request a turn's next provider call sends; `decoded` keeps the
    /// messages decoded for earlier calls of the turn.
    #[cfg(test)]
    pub(crate) fn turn_request(
        self: &Arc<Self>,
        settings: &Settings,
        tools: &ev_tools::ToolSet,
        decoded: &mut RequestMessages,
    ) -> Request {
        self.request_for(settings, Offer::Tools(tools), Some(decoded))
    }

    #[cfg(test)]
    pub(super) fn request_for(
        self: &Arc<Self>,
        settings: &Settings,
        offer: Offer<'_>,
        decoded: Option<&mut RequestMessages>,
    ) -> Request {
        let target = ReplayTarget::new(
            &settings.provider,
            &settings.model,
            !matches!(offer, Offer::Hosted),
        );
        self.request_snapshot(target, offer, decoded).request
    }

    /// The specs a provider call offers; their order is part of the cached prefix.
    pub(crate) fn tool_specs(&self, session: &Value, tools: &ev_tools::ToolSet) -> Vec<ToolSpec> {
        let mut specs = tools.fixed_specs();
        specs.push(ev_tools::codemode::spec_with_tools(
            self.config.prompt_lab.as_deref(),
            |_| true,
        ));
        if !session["parent"].is_object() {
            specs.push(question_spec());
            specs.push(crate::async_questions::spec());
        }
        if self.native_planning(text(&session["settings"], "provider")) {
            specs.push(crate::planning::spec());
        }
        specs.push(crate::delegation::subagent_spec());
        specs.extend(
            ev_tools::sessions::definitions()
                .into_iter()
                .filter(|tool| match tool.name.as_str() {
                    ev_tools::sessions::SUBMIT
                    | ev_tools::sessions::ANSWER
                    | ev_tools::sessions::ARCHIVE_PREVIEW
                    | ev_tools::sessions::ARCHIVE_APPLY => crate::assistant::is_standing(session),
                    // a subagent works for its parent, not for a person.
                    ev_tools::sessions::SCHEDULE => {
                        !session["parent"].is_object()
                            && crate::schedules::check_manual_only(session).is_ok()
                            && self.config.schedules.is_some()
                    }
                    _ => true,
                })
                .map(|tool| {
                    if tool.name == ev_tools::sessions::UPDATE
                        && !crate::assistant::is_standing(session)
                    {
                        own_update_spec(tool)
                    } else {
                        tool
                    }
                }),
        );
        if self.config.bugs.is_some() {
            specs.push(crate::bugs::spec());
        }
        tools.add_specs(&mut specs);
        specs
    }

    /// What the assistant's previous session said last, if `session` follows
    /// one whose journal is still there.
    fn earlier_exchange(&self, session: &Value) -> Option<&[Arc<Message>]> {
        let previous = session["assistant"]["previous"]
            .as_str()
            .filter(|id| crate::valid_id(id))?;
        let journal = self.config.directory.join(format!("{previous}.jsonl"));
        journal.is_file().then(|| {
            self.assistant_history
                .get_or_init(|| self.previous_exchange(session).unwrap_or_default())
                .as_slice()
        })
    }

    /// The instructions and the tools of a request that makes `offer`. The
    /// prompt names only the tools the request offers.
    fn offered(
        self: &Arc<Self>,
        session: &Value,
        offer: Offer<'_>,
        goal: Goal,
    ) -> (String, Vec<ToolSpec>) {
        let lab = self.config.prompt_lab.as_deref();
        match offer {
            Offer::Tools(tools) => {
                let mut specs = self.tool_specs(session, tools);
                if goal != Goal::None {
                    specs.extend(crate::goals::goal_specs());
                }
                let mut instructions = crate::prompts::compose(session, &specs, lab);
                if goal == Goal::Working {
                    instructions.push_str("\n\n");
                    instructions.push_str(crate::goals::GOAL_POLICY);
                }
                (instructions, specs)
            }
            Offer::Nothing => (crate::prompts::compose(session, &[], lab), Vec::new()),
            Offer::Hosted => (crate::prompts::compose_claude(session, lab), Vec::new()),
        }
    }

    pub(super) fn request_snapshot(
        self: &Arc<Self>,
        target: ReplayTarget<'_>,
        offer: Offer<'_>,
        mut decoded: Option<&mut RequestMessages>,
    ) -> Snapshot {
        let Captured {
            session,
            conversation,
            records,
            repeated,
            notice,
            goal,
            through,
        } = Captured::of(&lock(&self.inner), target);
        // the records decode outside the session's lock.
        let mut messages = RequestMessages::project(
            self,
            decoded.as_deref_mut(),
            conversation,
            &records,
            repeated,
        );
        // a checkpoint or summary already incorporates the historical prefix.
        if records.start == 0
            && messages.len() == records.len()
            && let Some(history) = self.earlier_exchange(&session)
        {
            messages.splice(..0, history.iter().cloned());
        }
        let (mut instructions, specs) = self.offered(&session, offer, goal);
        if let Some(notice) = notice {
            instructions.push_str("\n\nPreviously delivered harness boundary, retained after compaction (historical context):\n");
            instructions.push_str(&notice);
        }
        let reader =
            || -> Arc<dyn ev_provider::BlobReader> { Arc::new(SessionBlobs(Arc::downgrade(self))) };
        let blobs = decoded.map_or_else(reader, |cache| {
            cache.blobs.get_or_insert_with(reader).clone()
        });
        Snapshot {
            request: Request {
                session: text(&session, "id").into(),
                cache_key: if text(&session, "cache_key").is_empty() {
                    text(&session, "id").into()
                } else {
                    text(&session, "cache_key").into()
                },
                instructions,
                messages,
                tools: specs,
                blobs: Some(blobs),
                single_attempt: false,
                max_output_tokens: None,
                reasoning_base: None,
            },
            records,
            through,
        }
    }

    /// Pin the wire effort for an uninterrupted conversation generation.
    /// Only the effective selection, established by the constructed provider,
    /// can add an update to the delivered input's durable history.
    pub(super) fn pin_reasoning(
        &self,
        connection: &str,
        provider: &dyn Provider,
        cancel: &AtomicBool,
    ) -> Result<Option<ReasoningEffort>> {
        let selected = provider.history_effort();
        let model = provider.model();
        let mut owner = lock(&self.inner);
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(effort) = selected else {
            return Ok(None);
        };
        if owner.state.reasoning_boundary().is_none() {
            return Ok(None);
        }
        let previous = owner.state.reasoning_pin_for(connection, model);
        let base = previous.map_or(effort, |(base, _)| base);
        if previous.is_some_and(|(_, last)| last == effort) {
            return Ok(Some(base));
        }
        self.append(
            &mut owner,
            "reasoning.effort",
            "reasoning_effort",
            json!({
                "effort":effort,
                "pin":{"connection":connection,"model":model,"base":base}
            }),
            AppendClass::Normal,
        )?;
        Ok(Some(base))
    }

    pub(crate) fn capture_prompt(&self, request: &Request, scope: &str) -> Result<()> {
        fn sources<'a>(owner: &'a Inner, scope: &str) -> &'a [ev_protocol::InstructionSource] {
            if scope == "compaction-summary" {
                return &[];
            }
            owner
                .named_turn_sources
                .as_ref()
                .map_or(&[], |frozen| frozen.sources.as_slice())
        }
        // compare and encode the tools, tens of kilobytes, outside the lock.
        let (turn, latest) = {
            let owner = lock(&self.inner);
            let turn = owner
                .state
                .turn
                .clone()
                .ok_or_else(|| SessionError::conflict("prompt requires an active turn"))?;
            (
                turn,
                owner.state.view.prompt.as_ref().map(|p| p.tools.clone()),
            )
        };
        let same_tools = latest.filter(|recorded| {
            recorded.len() == request.tools.len()
                && request
                    .tools
                    .iter()
                    .zip(&**recorded)
                    .all(|(tool, recorded)| records_as(tool, recorded.get()))
        });
        // readers take the latest record at or before a turn. skip a
        // duplicate only while the compared tools are still current.
        if let Some(tools) = same_tools {
            let owner = lock(&self.inner);
            if owner.state.turn.as_ref() == Some(&turn)
                && owner.state.view.prompt.as_ref().is_some_and(|previous| {
                    Arc::ptr_eq(&tools, &previous.tools)
                        && *previous.instructions == *request.instructions
                        && previous.scope == scope
                        && previous.instruction_sources == sources(&owner, scope)
                })
            {
                return Ok(());
            }
        }
        let mut prompt = json!({
            "turn":turn, "instructions":request.instructions, "scope":scope, "tools":request.tools
        });
        let mut owner = lock(&self.inner);
        if owner.state.turn.as_ref() != Some(&turn) {
            return Err(SessionError::conflict(
                "turn changed while capturing prompt",
            ));
        }
        let sources = sources(&owner, scope);
        if !sources.is_empty() {
            prompt["instruction_sources"] = json!(sources);
        }
        self.append(&mut owner, "prompt", "prompt", prompt, AppendClass::Normal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_tool_is_matched_whole() {
        let tool = super::ToolSpec {
            name: "n\u{1}\"é".into(),
            description: "d\\\n".into(),
            parameters: serde_json::json!({"b":[1,-0.5,1e300],"a":{"":null}}).into(),
        };
        let text = serde_json::json!(tool).to_string();
        assert!(records_as(&tool, &text));
        for end in (0..text.len()).filter(|&end| text.is_char_boundary(end)) {
            assert!(!records_as(&tool, &text[..end]), "{end}");
        }
        assert!(!records_as(&tool, &format!("{text} ")));
        let spaced = text.replacen(':', ": ", 1);
        assert!(!records_as(&tool, &spaced));
        for other in [
            super::ToolSpec {
                name: "n".into(),
                ..tool.clone()
            },
            super::ToolSpec {
                parameters: serde_json::json!({"b":[1,-0.5,1e300],"a":{"":0}}).into(),
                ..tool.clone()
            },
        ] {
            assert!(!records_as(&other, &text));
        }
    }
}
