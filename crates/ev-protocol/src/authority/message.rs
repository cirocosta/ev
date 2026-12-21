//! What the fold reads of a message record, from its `Value` or straight
//! from its journal line. Most records of a journal are messages, and a
//! load folds them from text without building a `Value` of each.
use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, de::value::MapAccessDeserializer};
use serde_json::Value;
use serde_json::value::RawValue;

use super::shape::{AttachmentShape, Each, ReplayShape, Str};
use super::{flag, list, present, text};
use crate::model::deserialize_default;
use crate::{Event, Plan, Run, SearchFacts, SubagentFacts, Time};

/// What admission, retention and the view read of an admitted message:
/// read from its `Value` by [`MessageFields::of`], or decoded from its
/// line by [`decode`]. Mail, delegation results and memory facts are
/// read from the `Value` alone, which [`decode`] leaves to it.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // independent flags read from journal messages.
pub(super) struct MessageFields<'a> {
    pub role: Cow<'a, str>,
    pub tool_call_id: Cow<'a, str>,
    pub tool_calls: Calls<'a>,
    pub input: Cow<'a, str>,
    pub skill: Cow<'a, str>,
    pub failed: bool,
    pub planning: bool,
    pub voice: bool,
    pub human_shell: bool,
    /// `facts.edit.path` of a tool result, when `facts.edit` is set.
    pub edit: Option<Cow<'a, str>>,
}
impl<'a> MessageFields<'a> {
    /// The fields of `m`, an admitted message, as the fold reads them.
    pub fn of(m: &'a Value) -> Self {
        let role = text(m, "role");
        let facts = &m["facts"];
        let edit = role == "tool" && present(facts, "edit");
        Self {
            role: role.into(),
            tool_call_id: text(m, "tool_call_id").into(),
            tool_calls: Calls::Values(list(m, "tool_calls")),
            input: text(m, "input").into(),
            skill: text(m, "skill").into(),
            failed: flag(m, "failed"),
            planning: flag(m, "planning"),
            voice: flag(m, "voice"),
            human_shell: flag(m, "human_shell"),
            edit: edit.then(|| text(&facts["edit"], "path").into()),
        }
    }
}

/// A message's tool calls, as values or decoded from its line; read
/// from values when read, which saves the `Value` path a copy.
pub(super) enum Calls<'a> {
    Values(&'a [Value]),
    Lines(Vec<CallLine<'a>>),
}
impl Calls<'_> {
    /// The id and name of each call.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        let (values, lines) = match self {
            Self::Values(values) => (*values, &[][..]),
            Self::Lines(lines) => (&[][..], lines.as_slice()),
        };
        let values = values.iter().map(|c| (text(c, "id"), text(c, "name")));
        values.chain(lines.iter().map(|c| (&*c.id, &*c.name)))
    }
}
impl fmt::Debug for Calls<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// A tool call of a message: its id and name, its arguments checked.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct CallLine<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[allow(dead_code)] // checked, not read.
    arguments: IgnoredAny,
}

/// The message record `text`, one JSON value as a `Value` decodes it, as
/// its event for the view and the fields the fold reads, when the text
/// decodes so as a `Value` of it would: every field both decoders read
/// it as, objects where the `Value` path reads keys, and no mail,
/// delegation result, or memory facts. Anything else is `None`, for the
/// `Value` path to decide. The text must hold none of `serde_json`'s
/// private tokens, which a `Value` reads as numbers or raw JSON. Being
/// valid, values whose type alone matters are skipped, not decoded.
pub(super) fn decode(text: &str) -> Option<(Event, MessageFields<'_>)> {
    let Map(record) = serde_json::from_str::<Map<RecordLine>>(text).ok()?;
    if record.kind != "message" {
        return None;
    }
    let Map(m) = record.message;
    let (edit, plan, proposal) = m.facts.map_or((None, None, None), |Map(facts)| {
        (
            facts.edit.map(|Map(edit)| edit.path),
            facts.plan,
            facts.proposal,
        )
    });
    let edit = edit.filter(|_| m.role == "tool");
    let fields = MessageFields {
        role: m.role,
        tool_call_id: m.tool_call_id,
        tool_calls: Calls::Lines(m.tool_calls),
        input: m.input,
        skill: m.skill,
        failed: m.failed,
        planning: m.planning,
        voice: m.voice,
        human_shell: m.human_shell,
        edit,
    };
    let message = view_message(&fields, plan, proposal, m.skipped, m.interrupted);
    Some((message_event(record.seq, record.time, message), fields))
}

/// The message the view folds for `fields`, with `plan` from its facts.
/// The view reads only the role, input, failure, plan, and a delegation
/// result's text (`State::apply_message`), and [`decode`] takes no
/// delegation result; the rest stays empty rather than copied.
fn view_message(
    fields: &MessageFields<'_>,
    plan: Option<Plan>,
    proposal: Option<crate::PlanProposal>,
    skipped: bool,
    interrupted: bool,
) -> crate::Message {
    crate::Message {
        delegation: String::new(),
        mail: String::new(),
        role: fields.role.as_ref().into(),
        phase: String::new(),
        text: String::new(),
        tool_calls: fields
            .tool_calls
            .iter()
            .filter(|(_, name)| matches!(*name, "present_plan" | crate::async_question::TOOL))
            .map(|(id, name)| crate::ToolCall {
                id: id.into(),
                name: name.into(),
                arguments: Value::Null,
            })
            .collect(),
        tool_call_id: fields.tool_call_id.as_ref().into(),
        human_shell: fields.human_shell,
        input: fields.input.as_ref().into(),
        from: crate::WorkInput::Other,
        async_answer: None,
        failed: fields.failed,
        interrupted,
        skipped,
        facts: (plan.is_some() || proposal.is_some()).then(|| {
            Box::new(crate::Facts {
                plan,
                proposal,
                ..crate::Facts::default()
            })
        }),
        call: None,
        run: None,
        marks: Vec::new(),
        attachments: Vec::new(),
        memory: None,
        skill: String::new(),
        planning: fields.planning,
        voice: fields.voice,
    }
}

/// The event of message record `seq` at `time`, holding `message`.
fn message_event(seq: u64, time: Time, message: crate::Message) -> Event {
    Event {
        seq,
        time,
        kind: crate::TYPE_MESSAGE.into(),
        session: None,
        project_association: None,
        delegation: None,
        delegation_budget: None,
        file_edit: None,
        shell_lifecycle: None,
        workspace_base: None,
        workspace_sources: None,
        workspace_ready: None,
        workspace_error: None,
        input: None,
        discard: None,
        turn_start: None,
        mail: None,
        message: Some(message),
        thinking: None,
        reasoning: None,
        prompt: None,
        approval: None,
        decision: None,
        question: None,
        async_question: None,
        answer: None,
        turn_end: None,
        compact: None,
        settings: None,
        meta: None,
        fork_created: None,
        fork_origin: None,
        observation: None,
        goal: None,
        planning: None,
        memory: None,
        voice: None,
        diagram_repair: None,
        codemode_call: None,
        codemode_result: None,
        status: None,
        text: None,
        live: None,
        control: None,
        child_activity: None,
        ping: None,
    }
}

/// A message record, as `Event` decodes one with nothing but its message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordLine<'a> {
    #[serde(default)]
    seq: u64,
    #[serde(deserialize_with = "crate::event::server_time")]
    time: Time,
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    message: Map<MessageLine<'a>>,
}

/// A message as both `crate::Message` (the event) and `model::Message`
/// (admission, and the record when read) decode it: each field takes
/// only what both take. Strings the fold reads are borrowed where the
/// text allows; the others are checked without copying.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // fields after `facts` are checked, not read.
#[allow(clippy::struct_excessive_bools)] // independent flags mirror the wire protocol.
struct MessageLine<'a> {
    #[serde(borrow)]
    role: Cow<'a, str>,
    #[serde(default, borrow)]
    tool_call_id: Cow<'a, str>,
    #[serde(default, borrow, deserialize_with = "objects")]
    tool_calls: Vec<CallLine<'a>>,
    #[serde(default, borrow)]
    input: Cow<'a, str>,
    #[serde(default, borrow)]
    skill: Cow<'a, str>,
    #[serde(default)]
    failed: bool,
    #[serde(default)]
    planning: bool,
    #[serde(default)]
    voice: bool,
    #[serde(default)]
    human_shell: bool,
    #[serde(default, borrow)]
    facts: Option<Map<FactsLine<'a>>>,
    // mail and delegation results are checked against their text, and
    // memory facts are kept as values: the `Value` path reads those.
    #[serde(default)]
    mail: Blank,
    #[serde(default)]
    delegation: Blank,
    #[serde(default)]
    memory: Option<Unread>,
    #[serde(default)]
    text: Quoted,
    #[serde(default, deserialize_with = "deserialize_default")]
    phase: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    replay: Option<ReplayShape>,
    #[serde(default, deserialize_with = "deserialize_default")]
    attachments: Each<AttachmentShape>,
    // the event takes any marks; admission checks them when not null.
    #[serde(default)]
    marks: Option<Each<MarkShape>>,
    #[serde(default)]
    call: Option<CallShape>,
    #[serde(default)]
    run: Option<Run>,
    #[serde(default)]
    interrupted: bool,
    #[serde(default)]
    skipped: bool,
}

/// `crate::Facts`, its edit's path read and its plan kept for the view.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct FactsLine<'a> {
    shell: Option<ShellShape>,
    // lenient: any JSON.
    tests: IgnoredAny,
    #[serde(borrow)]
    edit: Option<Map<EditLine<'a>>>,
    diff: IgnoredAny,
    read: Option<ReadShape>,
    search: Option<SearchFacts>,
    subagent: Option<SubagentFacts>,
    subagents: Each<SubagentFacts>,
    plan: Option<Plan>,
    proposal: Option<crate::PlanProposal>,
    memory: Option<Unread>,
}
/// `crate::ShellFacts`, checked.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct ShellShape {
    id: Str,
    exit_code: Option<i64>,
    duration_ms: i64,
    background: bool,
    output_bytes: u64,
    output_lines: u64,
    truncated: bool,
}
/// `crate::EditFacts`, its path read.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct EditLine<'a> {
    #[serde(borrow)]
    path: Cow<'a, str>,
    added: u64,
    removed: u64,
    created: bool,
    before_hash: Str,
    after_hash: Str,
    before: Quoted,
}
/// `crate::ReadFacts`, checked.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct ReadShape {
    path: Str,
    start: u64,
    end: u64,
    total: u64,
}
/// `crate::Mark`, checked.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct MarkShape {
    kind: Str,
    src: [usize; 2],
    text: [usize; 2],
    #[serde(rename = "ref")]
    reference: Str,
    calls: Each<Str>,
    path: Str,
    line: usize,
    end_line: usize,
    invalid: Str,
}
/// `crate::ModelCall`, checked.
#[derive(Deserialize)]
#[allow(dead_code)] // checked, not read.
struct CallShape {
    start: Time,
    #[serde(default)]
    duration_ms: i64,
    #[serde(default)]
    first_output_ms: i64,
    #[serde(default)]
    retries: i64,
    #[serde(default)]
    retry_wait_ms: i64,
    #[serde(default)]
    usage: UsageShape,
    #[serde(default)]
    cache_reported: Option<crate::model::CacheReported>,
    #[serde(default)]
    images_left_out: Option<u64>,
    #[serde(default)]
    cache_breakpoints: Option<crate::model::Breakpoints>,
    #[serde(default)]
    record_end: Option<usize>,
}
/// `crate::Usage`, checked.
#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)] // checked, not read.
struct UsageShape {
    input_tokens: i64,
    output_tokens: i64,
    cached_input_tokens: i64,
    cache_write_tokens: i64,
    reasoning_tokens: i64,
    // text takes fewer numbers as an f64 than a `Value`, which parses
    // the number's text: never one that a `Value` refuses.
    cost_usd: f64,
}

/// Breaks the build when a message type gains a field [`MessageLine`]
/// lacks: decode it there, as both decoders do, then name it here.
#[allow(dead_code)] // never called; it only has to compile.
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "exhaustive patterns enumerate every field in the message shapes"
)]
fn lines_cover_every_field(
    message: &crate::Message,
    model: &crate::model::Message,
    facts: &crate::Facts,
    shell: &crate::ShellFacts,
    edit: &crate::EditFacts,
    read: &crate::ReadFacts,
    mark: &crate::Mark,
    call: &crate::ModelCall,
    usage: &crate::Usage,
) {
    let crate::Message {
        delegation: _,
        mail: _,
        role: _,
        phase: _,
        text: _,
        tool_calls: _,
        tool_call_id: _,
        input: _,
        from: _,
        async_answer: _,
        failed: _,
        interrupted: _,
        skipped: _,
        facts: _,
        call: _,
        run: _,
        marks: _,
        attachments: _,
        memory: _,
        skill: _,
        planning: _,
        voice: _,
        human_shell: _,
    } = message;
    // with the fields above, the model's.
    let crate::model::Message {
        role: _,
        phase: _,
        text: _,
        tool_calls: _,
        tool_call_id: _,
        replay: _,
        attachments: _,
        reasoning_effort: _,
    } = model;
    let crate::Facts {
        shell: _,
        tests: _,
        edit: _,
        diff: _,
        read: _,
        search: _,
        subagent: _,
        subagents: _,
        plan: _,
        proposal: _,
        memory: _,
    } = facts;
    let crate::ShellFacts {
        id: _,
        exit_code: _,
        duration_ms: _,
        background: _,
        output_bytes: _,
        output_lines: _,
        truncated: _,
    } = shell;
    let crate::EditFacts {
        path: _,
        added: _,
        removed: _,
        created: _,
        before_hash: _,
        after_hash: _,
        before: _,
    } = edit;
    let crate::ReadFacts {
        path: _,
        start: _,
        end: _,
        total: _,
    } = read;
    let crate::Mark {
        kind: _,
        src: _,
        text: _,
        reference: _,
        calls: _,
        path: _,
        line: _,
        end_line: _,
        invalid: _,
    } = mark;
    let crate::ModelCall {
        start: _,
        duration_ms: _,
        first_output_ms: _,
        retries: _,
        retry_wait_ms: _,
        usage: _,
        cache_reported: _,
        images_left_out: _,
        cache_breakpoints: _,
        record_end: _,
    } = call;
    let crate::Usage {
        input_tokens: _,
        output_tokens: _,
        cached_input_tokens: _,
        cache_write_tokens: _,
        reasoning_tokens: _,
        cost_usd: _,
    } = usage;
}

/// `T` from an object only. A derived struct also decodes from an array
/// of its fields, where the `Value` path, reading keys, finds none.
#[repr(transparent)]
struct Map<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Map<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
            type Value = Map<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Map<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Map)
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

/// A sequence of objects `T`.
fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    let objects = Vec::<Map<T>>::deserialize(deserializer)?;
    Ok(objects.into_iter().map(|Map(object)| object).collect())
}

/// A string, as `String` checks valid JSON: by its type alone, since
/// text holding no escapes need not be unescaped to be checked.
#[derive(Default)]
struct Quoted;
impl<'de> Deserialize<'de> for Quoted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(deserializer)?;
        if raw.get().starts_with('"') {
            Ok(Quoted)
        } else {
            Err(de::Error::invalid_type(
                de::Unexpected::Other(raw.get()),
                &"a string",
            ))
        }
    }
}

/// An empty string, or none.
#[derive(Default)]
struct Blank;
impl<'de> Deserialize<'de> for Blank {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl Visitor<'_> for Check {
            type Value = Blank;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an empty string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Blank, E> {
                if v.is_empty() {
                    Ok(Blank)
                } else {
                    Err(E::invalid_value(de::Unexpected::Str(v), &self))
                }
            }
        }
        deserializer.deserialize_str(Check)
    }
}

/// A value [`decode`] leaves to the `Value` path; only null, as `None`,
/// decodes.
struct Unread;
impl<'de> Deserialize<'de> for Unread {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(de::Error::custom("read from a Value"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::check_message;
    use super::super::text::private_token;
    use super::*;
    use crate::AuthoritativeState;
    use bytes::Bytes;
    use serde_json::json;

    /// Fold `text` into a copy of `state` from its line and from its
    /// `Value`: the results and states must match, and when the line
    /// decodes, a `Value` of it must decode and admit, and read as the
    /// same fields. Returns whether it decoded.
    fn fold_both(state: &AuthoritativeState, text: &str) -> bool {
        let Ok(raw) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        let decoded = (!private_token(text))
            .then(|| decode(text))
            .flatten()
            .map(|(event, fields)| (event.seq, format!("{fields:?}")));
        if let Some((seq, fields)) = &decoded {
            let event = Event::deserialize(&raw);
            assert!(event.is_ok(), "{text}: {event:?}");
            assert_eq!(*seq, event.unwrap().seq, "{text}");
            let message = &raw["message"];
            assert!(check_message(message).is_ok(), "{text}");
            assert_eq!(
                *fields,
                format!("{:?}", MessageFields::of(message)),
                "{text}"
            );
        }
        let line = Bytes::from(format!("{text}\n"));
        let (mut by_text, mut by_value) = (state.clone(), state.clone());
        let from_text = by_text.apply_text(text, &line);
        let from_value = by_value.apply_line(&raw, &line);
        assert_eq!(from_text, from_value, "{text}");
        assert_eq!(format!("{by_text:?}"), format!("{by_value:?}"), "{text}");
        decoded.is_some()
    }

    /// Values that a field may hold in a damaged or crafted line.
    const ODD: &[&str] = &[
        "null",
        "true",
        "1",
        "-0",
        "-1",
        "1.50",
        "1e400",
        "9223372036854775808",
        "\"\"",
        "\"x\"",
        "\"call\"",
        "[]",
        "{}",
        r#"[["a","b"]]"#,
        r#"["a","b",{}]"#,
        r#"[{"id":"x"}]"#,
        r#"{"path":"p"}"#,
        r#"{"$serde_json::private::Number":"1"}"#,
    ];

    /// Every path to a value in `value`, to a depth of four.
    fn paths(value: &Value, at: &mut Vec<Value>, out: &mut Vec<Vec<Value>>) {
        if at.len() >= 4 {
            return;
        }
        let children: Vec<(Value, &Value)> = match value {
            Value::Object(fields) => fields.iter().map(|(k, v)| (json!(k), v)).collect(),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, v)| (json!(i), v))
                .collect(),
            _ => return,
        };
        for (key, child) in children {
            at.push(key);
            out.push(at.clone());
            paths(child, at, out);
            at.pop();
        }
    }
    fn place<'v>(value: &'v mut Value, path: &[Value]) -> &'v mut Value {
        path.iter().fold(value, |value, key| match key {
            Value::String(key) => &mut value[key.as_str()],
            key => &mut value[usize::try_from(key.as_u64().unwrap()).unwrap()],
        })
    }

    /// `record`, a message record, changed in each way a damaged or
    /// crafted line could be.
    fn mutations(record: &Value) -> Vec<String> {
        let text = record.to_string();
        let mut texts = vec![
            text.replace(",\"", ", \""),
            text.replacen(r#""message":{"#, r#""message":{"role":"user","#, 1),
            text.replacen(r#""message":{"#, r#""message":{"future":1,"#, 1),
            text.replacen(r#""message":{"#, r#""message":{"r\u006fle":"tool","#, 1),
            text.replacen(r#""message":{"#, r#""message":{"in\u0070ut":"x","#, 1),
            text.replacen('{', r#"{"prompt":null,"#, 1),
            text.replacen('{', r#"{"message":null,"#, 1),
        ];
        let mut all = Vec::new();
        paths(record, &mut Vec::new(), &mut all);
        for path in all {
            let mut removed = record.clone();
            if let [parent @ .., Value::String(key)] = path.as_slice()
                && let Some(fields) = place(&mut removed, parent).as_object_mut()
            {
                fields.remove(key);
                texts.push(removed.to_string());
            }
            for odd in ODD {
                let mut changed = record.clone();
                *place(&mut changed, &path) = json!("\u{1}");
                texts.push(changed.to_string().replacen(r#""\u0001""#, odd, 1));
            }
        }
        texts
    }

    /// Message records of the kinds journals hold, written in ways their
    /// writers do and do not write them.
    fn probes(seq: u64, time: &str, turn_calls: &[String]) -> Vec<String> {
        let record = |message: Value| {
            json!({"seq": seq, "time": time, "type": "message", "message": message}).to_string()
        };
        let call = turn_calls
            .first()
            .cloned()
            .unwrap_or_else(|| "call_1".into());
        let mut probes = vec![
            record(
                json!({"role": "assistant", "call": {"model": "gpt-5.5", "start": "2026-10-25T16:08:00.123417+02:00",
                    "duration_ms": 900, "usage": {"input_tokens": 4, "cached_input_tokens": 3, "output_tokens": 50}},
                "tool_calls": [{"id": "call_new", "name": "shell", "arguments": {"command": "ls\n\t\"x\""}}],
                "replay": {"provider": "codex", "model": "gpt-5.5", "items": [
                    {"type": "reasoning", "id": "rs_1", "encrypted_content": "abc+/", "summary": []},
                    {"type": "function_call", "id": "fc_1", "call_id": "call_new", "name": "shell"}]}}),
            ),
            record(
                json!({"role": "tool", "tool_call_id": call, "text": "out\n", "failed": false,
                "attachments": [], "facts": {"diff": null, "edit": null, "memory": null, "plan": null,
                    "read": null, "search": null, "shell": {"id": "7", "exit_code": 0, "duration_ms": 5,
                        "output_bytes": 4, "output_lines": 1}, "subagent": null, "tests": null},
                "run": {"start": time, "duration_ms": 5}}),
            ),
            record(
                json!({"role": "tool", "tool_call_id": call, "text": "edited",
                "facts": {"edit": {"path": "/w/a\u{e9}.rs", "added": 1, "removed": 2, "created": false,
                    "before_hash": "a", "after_hash": "b"},
                    "diff": {"path": "/w/a.rs", "hunks": [{"lines": ["+x"]}]},
                    "tests": {"runner": "cargo", "files": 3}}}),
            ),
            record(
                json!({"role": "tool", "tool_call_id": call, "text": "planned",
                "facts": {"plan": {"title": "t", "goal": "g", "steps": [{"text": "s", "status": "done"}]},
                    "read": {"path": "/w/r", "start": 1, "end": 2, "total": 3},
                    "search": {"matches": 1, "files": 1, "limited": false},
                    "subagent": {"child": "c", "machine": "m", "status": "done"}}}),
            ),
            record(
                json!({"role": "tool", "tool_call_id": call, "text": "failed plan", "failed": true,
                "facts": {"plan": {"title": "t", "steps": []}}}),
            ),
            record(
                json!({"role": "assistant", "text": "see [x](ev:ref/1)", "phase": "final",
                "marks": [{"kind": "ref", "src": [4, 17], "text": [5, 6], "ref": "1", "calls": ["c"],
                    "path": "", "line": 0, "end_line": 0, "invalid": ""}]}),
            ),
            record(json!({"role": "assistant", "marks": [["ref", [0, 1], [0, 1]]]})),
            record(json!({"role": "assistant", "marks": [{"src": [0]}]})),
            record(json!({"role": "assistant", "marks": "bad"})),
            record(
                json!({"role": "user", "text": "look", "attachments": [{"ref": "r", "name": "n",
                "mime": "image/png", "size": 1, "width": 2, "height": 3}]}),
            ),
            record(json!({"role": "user", "text": "look", "attachments": [{"size": -1}]})),
            record(json!({"role": "user", "text": "look", "attachments": [{"size": 1.5}]})),
            record(json!({"role": "user", "text": "look", "attachments": "bad"})),
            record(json!({"role": "user", "text": "plan", "planning": true})),
            record(json!({"role": "user", "text": "Voice discussion context (", "voice": true})),
            record(
                json!({"role": "user", "text": "[ev memory]", "memory": {"facts": [], "forgotten": []}}),
            ),
            record(json!({"role": "user", "text": "[ev memory]", "memory": null})),
            record(json!({"role": "user", "text": "mail", "mail": "m1"})),
            record(json!({"role": "user", "text": "mail", "mail": ""})),
            record(json!({"role": "user", "text": "done", "delegation": "child"})),
            record(json!({"role": "user", "text": "done", "delegation": ""})),
            record(
                json!({"role": "tool", "tool_call_id": call, "facts": {"memory": {"action": "remember",
                "facts": [{"id": "f", "level": "session", "text": "x"}]}}}),
            ),
            record(json!({"role": "tool", "tool_call_id": call, "facts": {"memory": null}})),
            record(json!({"role": "tool", "tool_call_id": call, "facts": {"future": 1}})),
            record(json!({"role": "tool", "tool_call_id": call, "facts": ["shell"]})),
            record(json!({"role": "tool", "tool_call_id": call, "facts": {"edit": ["/w/a"]}})),
            record(json!({"role": "assistant", "tool_calls": [["call_seq", "shell", {}]]})),
            record(
                json!({"role": "assistant", "tool_calls": [{"id": "dup", "name": "a"}, {"id": "dup", "name": "b"}]}),
            ),
            record(json!({"role": "assistant", "tool_calls": [{"id": null}]})),
            record(json!({"role": "assistant", "replay": {"items": null}, "phase": null})),
            record(json!({"role": "assistant", "replay": ["p", "m", [1]]})),
            record(
                json!({"role": "assistant", "run": {"start": time}, "skill": "s", "interrupted": true, "skipped": true}),
            ),
            record(json!({"role": "assistant", "run": {"duration_ms": 1}})),
            record(json!({"role": "assistant", "call": {"start": "yesterday"}})),
            record(
                json!({"role": "assistant", "text": "t", "call": {"model": "m", "start": time, "duration_ms": 9,
                    "usage": {"input_tokens": 9}, "cache_reported": {"read": true, "write": false},
                    "images_left_out": 4, "cache_breakpoints": "refused", "record_end": 3}}),
            ),
            record(
                json!({"role": "assistant", "text": "t", "call": {"start": time,
                    "cache_reported": {}, "cache_breakpoints": "later"}}),
            ),
            record(json!({"role": null})),
            record(json!({"text": "no role"})),
        ];
        probes.extend(crafted(seq, time, &call));
        probes
    }

    /// Message records written as `serde_json` would not write them, and
    /// an assistant message costing each of many numbers.
    fn crafted(seq: u64, time: &str, call: &str) -> Vec<String> {
        let mut crafted = vec![
            // repeated, escaped, and misplaced keys.
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"user","role":"tool","tool_call_id":"{call}"}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"tool","tool_call_id":"{call}","facts":{{"edit":{{"path":"a","path":"b"}}}}}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"tool","tool_call_id":"{call}","facts":{{"edit":{{"p\u0061th":"a"}}}}}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","typ\u0065":"mess\u0061ge","message":{{"role":"user"}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","type":"message","message":{{"role":"user"}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"user"}},"message":{{"role":"tool"}}}}"#
            ),
            format!(r#"[{seq},"{time}","message"]"#),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"assistant","text":{{"$serde_json::private::Number":"1"}}}}}}"#
            ),
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"assistant","arguments":{{"\u0024serde_json::private::RawValue":"1"}}}}}}"#
            ),
            format!(r#"{{"seq":-0,"time":"{time}","type":"message","message":{{"role":"user"}}}}"#),
            format!(
                r#"{{"seq":{seq}.0,"time":"{time}","type":"message","message":{{"role":"user"}}}}"#
            ),
            format!(r#"{{"time":"{time}","type":"message","message":{{"role":"user"}}}}"#),
        ];
        let model_call = |cost: &str| {
            format!(
                r#"{{"seq":{seq},"time":"{time}","type":"message","message":{{"role":"assistant","text":"t","call":{{"model":"m","start":"{time}","duration_ms":9,"usage":{{"input_tokens":1,"cost_usd":{cost}}}}}}}}}"#
            )
        };
        // text decodes fewer numbers as an f64 than a `Value` does.
        for cost in [
            "0",
            "-0",
            "1",
            "-1",
            "0.5",
            "1.5",
            "1.50",
            "0.0123",
            "1e-7",
            "1.5e-5",
            "1.5e-05",
            "7.038531e-26",
            "1E2",
            "1e2",
            "100.0",
            "1e400",
            "-1e400",
            "1e-400",
            "9223372036854775808",
            "18446744073709551616",
            "340282366920938463463374607431768211456",
            "-9223372036854775809",
            "0.30000000000000004",
            "1.7976931348623157e308",
            "2.2250738585072014e-308",
            "5e-324",
            "\"1\"",
            "null",
            "true",
            "[]",
            "{}",
        ] {
            crafted.push(model_call(cost));
        }
        crafted
    }

    #[test]
    fn message_lines_fold_as_their_values_do() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let (mut decoded, mut messages, mut lines) = (0, 0, 0);
        // the mutations of one message of each shape and role.
        let mut shapes = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let mut state = AuthoritativeState::default();
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let record: Value = serde_json::from_str(line).unwrap();
                if record["type"] == "message" {
                    // probes where a turn's first message or a tool result
                    // could come.
                    let first = state.turn_messages == state.message_records.len();
                    if first || !state.turn_open.is_empty() {
                        let time = text(&record, "time");
                        let calls: Vec<_> =
                            state.turn_open.iter().map(|(id, _)| id.clone()).collect();
                        for probe in probes(state.last_seq + 1, time, &calls) {
                            lines += usize::from(fold_both(&state, &probe));
                        }
                    }
                    let mut all = Vec::new();
                    paths(&record, &mut Vec::new(), &mut all);
                    let shape: Vec<_> = all
                        .iter()
                        .map(|path| {
                            let keys = path.iter().map(|key| key.as_str().unwrap_or("*"));
                            keys.collect::<Vec<_>>().join(".")
                        })
                        .collect();
                    if shapes.insert((shape, record["message"]["role"].to_string())) {
                        for text in mutations(&record) {
                            lines += usize::from(fold_both(&state, &text));
                        }
                    }
                    let m = &record["message"];
                    // every message the `Value` path need not read decodes.
                    let plain = text(m, "mail").is_empty()
                        && text(m, "delegation").is_empty()
                        && m["memory"].is_null()
                        && m["facts"]["memory"].is_null();
                    messages += usize::from(plain);
                    decoded += usize::from(decode(line).is_some());
                }
                fold_both(&state, line);
                state
                    .apply_text(line, &Bytes::from(format!("{line}\n")))
                    .unwrap();
            }
        }
        assert!(messages > 150, "{messages}");
        assert_eq!(decoded, messages);
        assert!(lines > 1000, "{lines}");
    }

    #[test]
    fn proposal_lines_preserve_identity_facts_and_result_flags() {
        let mut state = AuthoritativeState::default();
        let mut seq = 0;
        for (kind, payload) in [
            ("session", json!({"id":"abc","cwd":"/work"})),
            ("planning", json!({"enabled":true})),
            ("turn.start", json!({"id":"turn"})),
            (
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"p","name":"present_plan","arguments":{}}]}),
            ),
        ] {
            seq += 1;
            let mut raw = json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":kind});
            raw[kind.replace('.', "_")] = payload;
            let text = raw.to_string();
            fold_both(&state, &text);
            state
                .apply_text(&text, &Bytes::from(format!("{text}\n")))
                .unwrap();
        }
        for flag in [None, Some("failed"), Some("skipped"), Some("interrupted")] {
            let mut raw = json!({"seq":5,"time":"2026-10-18T12:00:00Z","type":"message","message":{"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"v1"}}}});
            if let Some(flag) = flag {
                raw["message"][flag] = json!(true);
            }
            let text = raw.to_string();
            assert!(fold_both(&state, &text));
            let mut replay = state.clone();
            replay
                .apply_text(&text, &Bytes::from(format!("{text}\n")))
                .unwrap();
            assert_eq!(
                replay.view.planning.as_ref().unwrap().proposal.is_some(),
                flag.is_none()
            );
            for mutation in mutations(&raw) {
                fold_both(&state, &mutation);
            }
        }
    }

    /// A message decodes from its line when written as its writers write
    /// it, and from text a `Value` of which would read the same.
    #[test]
    fn written_messages_decode() {
        let time = "2026-10-25T16:08:00.123417+02:00";
        let probes = probes(3, time, &[]);
        for (at, probe) in probes.iter().enumerate().take(6) {
            assert!(decode(probe).is_some(), "{at}: {probe}");
        }
        for cost in [
            "0",
            "-0",
            "1.5",
            "1.50",
            "0.0123",
            "1e-7",
            "1E2",
            "7.038531e-26",
        ] {
            let probe = probes
                .iter()
                .find(|p| p.contains(&format!("\"cost_usd\":{cost}}}")))
                .unwrap();
            assert!(decode(probe).is_some(), "{probe}");
        }
        for cost in ["\"1\"", "null", "[]"] {
            let probe = probes
                .iter()
                .find(|p| p.contains(&format!("\"cost_usd\":{cost}}}")))
                .unwrap();
            assert!(decode(probe).is_none(), "{probe}");
        }
    }
}
