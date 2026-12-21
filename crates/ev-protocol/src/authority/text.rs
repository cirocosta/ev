//! Folding a journal line from its text: records the fold needs only as
//! an `Event`, and messages, decode straight from the line, without a
//! `Value` first.
use std::borrow::Cow;

use bytes::Bytes;
use serde::Deserialize;
use serde_json::Value;

use super::{AuthoritativeState, AuthorityError, MessageFields, PreparedEvent};
use crate::Event;

/// What a record that decodes from its text keeps as its JSON: nothing
/// reads it, since only kinds that do not read their JSON decode so, and
/// messages without the fields read from it.
static UNREAD: Value = Value::Null;

impl AuthoritativeState {
    /// [`Self::apply_line`] for the journal line `line`, whose text
    /// `text` is one JSON value as `Value` decodes it, as the journal
    /// checks. A record the fold reads only as an `Event` decodes from
    /// the text when that gives the event a `Value` of it would, and a
    /// message when the text gives what the fold reads of it as a
    /// `Value` would; any other record, or one whose admission fails,
    /// decodes as a `Value` first, so the state and errors are those of
    /// `apply_line`.
    pub fn apply_text(&mut self, text: &str, line: &Bytes) -> Result<(), AuthorityError> {
        if let Some((event, message)) = decode(text)
            && let Ok(prepared) = self.prepare_event(&UNREAD, event, message)
        {
            return self.apply_prepared(PreparedEvent {
                line: Some(line),
                ..prepared
            });
        }
        let raw: Value = serde_json::from_str(text).map_err(|error| AuthorityError {
            seq: 0,
            message: format!("invalid event: {error}"),
        })?;
        self.apply_line(&raw, line)
    }

    /// [`Self::prepare_line`] for `raw`, whose journal line is `line`:
    /// the event and a message's fields decode from the line's text, as
    /// [`Self::apply_text`] reads them, without copying the strings of
    /// `raw`. A record the text does not decode alike, or one refused,
    /// is prepared from `raw`, so the result and errors are those of
    /// [`Self::prepare_line`].
    pub fn prepare_text<'a>(
        &self,
        raw: &'a Value,
        line: &'a Bytes,
    ) -> Result<PreparedEvent<'a>, AuthorityError> {
        if let Ok(text) = std::str::from_utf8(line)
            && let Some((event, message)) = decode(text)
            && let Ok(prepared) = self.prepare_event(raw, event, message)
        {
            return Ok(PreparedEvent {
                line: Some(line),
                ..prepared
            });
        }
        self.prepare_line(raw, line)
    }
}

/// A record's type, read without decoding the rest of it.
#[derive(Deserialize)]
struct Kind<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
}

/// The event `text` holds, with what the fold reads of a message, when
/// the fold reads its kind only as an event, or it is a message, and it
/// decodes from the text as from a `Value` of the text.
fn decode(text: &str) -> Option<(Event, Option<MessageFields<'_>>)> {
    let kind = match last_kind(text) {
        Some(kind) => Cow::Borrowed(kind),
        None => serde_json::from_str::<Kind>(text).ok()?.kind,
    };
    // a kind that is always decoded as a `Value` skips the token scan.
    let message = kind == crate::TYPE_MESSAGE;
    if !message && !super::EVENT_ONLY.contains(&&*kind) || private_token(text) {
        return None;
    }
    if message {
        let (event, message) = super::message::decode(text)?;
        return Some((event, Some(message)));
    }
    let event = serde_json::from_str(text).ok().filter(decodes_alike)?;
    Some((event, None))
}

/// The type of the record `text`, one JSON value, read from its end
/// when that is `"type":"<kind>"}`, as `serde_json` writes a record whose
/// other keys sort before it. The quotes there are not escaped, so the
/// type is the object's last key at its top, which a `Value` keeps.
fn last_kind(text: &str) -> Option<&str> {
    let text = text.trim_end_matches([' ', '\t', '\n', '\r']);
    let rest = text.strip_suffix("\"}")?;
    let open = rest.rfind('"')?;
    let kind = &rest[open + 1..];
    let before = rest[..open].strip_suffix("\"type\":")?;
    (!kind.contains('\\') && (before.ends_with(',') || before.ends_with('{'))).then_some(kind)
}

/// Whether `text` may name one of `serde_json`'s private tokens as a
/// key: a `Value` reads an object keyed by one as a number or raw JSON,
/// where a type decoding the text reads an object. Only a `\u00` escape
/// of a printable character could spell one without writing it out.
pub fn private_token(text: &str) -> bool {
    // `contains` searches far faster than `match_indices`.
    text.contains("$serde_json::private::")
        || text.contains("\\u00")
            && text.match_indices("\\u00").any(|(at, escape)| {
                text.as_bytes()
                    .get(at + escape.len())
                    .is_some_and(|digit| (b'2'..=b'7').contains(digit))
            })
}

/// Whether `e`, decoded from text without private tokens, is the event
/// that a `Value` of the same text decodes as. Payloads of types without
/// floats (which are `Eq`), raw JSON, or buffered content decode alike;
/// a prompt's tool specifications do when written as `serde_json` writes
/// them, and a goal does without a verdict, which holds floats, as an
/// observation does without its call, whose usage holds a cost. Text
/// parses floats its own way, and raw JSON from a `Value` is its new
/// encoding.
fn decodes_alike(e: &Event) -> bool {
    let Event {
        seq: _,
        time: _,
        kind: _,
        session,
        project_association,
        delegation: _,
        delegation_budget: _,
        file_edit,
        shell_lifecycle,
        workspace_base,
        workspace_sources,
        workspace_ready,
        workspace_error,
        input: _,
        discard: _,
        turn_start: _,
        mail,
        message,
        thinking: _,
        reasoning: _,
        prompt,
        approval,
        decision: _,
        question,
        async_question: _,
        answer: _,
        turn_end,
        compact,
        settings,
        meta: _,
        fork_created: _,
        fork_origin: _,
        observation,
        goal,
        planning: _,
        memory,
        voice,
        diagram_repair,
        codemode_call,
        codemode_result,
        status,
        text,
        live,
        control,
        child_activity,
        ping: _,
    } = e;
    session.is_none()
        && project_association.is_none()
        && file_edit.is_none()
        && shell_lifecycle.is_none()
        && workspace_base.is_none()
        && workspace_sources.is_none()
        && workspace_ready.is_none()
        && workspace_error.is_none()
        && mail.is_none()
        && message.is_none()
        && approval.is_none()
        && question.is_none()
        && turn_end.is_none()
        && compact.is_none()
        && settings.is_none()
        && memory.is_none()
        && voice.is_none()
        && diagram_repair.is_none()
        && codemode_call.is_none()
        && codemode_result.is_none()
        && status.is_none()
        && text.is_none()
        && live.is_none()
        && control.is_none()
        && child_activity.is_none()
        && prompt
            .as_ref()
            .is_none_or(|p| p.tools.iter().all(|tool| canonical(tool.get())))
        && goal.as_ref().is_none_or(|goal| goal.verdict.is_none())
        && observation.as_ref().is_none_or(|o| o.call.is_none())
}

/// The payloads [`decodes_alike`] takes hold no floats. A `Value` in one
/// would pass as `Eq`, and decodes alike: with `arbitrary_precision` it
/// keeps a number's text, where only a typed float parses it.
#[allow(dead_code)] // never called; it only has to compile.
fn float_free() {
    fn eq<T: Eq>() {}
    eq::<crate::DelegationChange>();
    eq::<crate::Input>();
    eq::<crate::Discard>();
    eq::<crate::TurnStart>();
    eq::<crate::Decision>();
    eq::<crate::Answer>();
    eq::<crate::MetaChange>();
    eq::<crate::Planning>();
    eq::<crate::Ping>();
    eq::<String>(); // a prompt's texts.
}

/// Whether `json`, one JSON value, is written as `serde_json` writes the
/// `Value` it decodes to: no blank between tokens; each object's keys in
/// order, without repeats or escapes; strings escaped
/// as `serde_json` escapes them; and exponents as `e` and a sign. A
/// `Value` keeps the other digits of a number as written.
fn canonical(json: &str) -> bool {
    enum Open<'a> {
        Array,
        /// An object and the last key it has shown.
        Object(Option<&'a [u8]>),
    }
    let bytes = json.as_bytes();
    let mut open = Vec::new();
    let mut key_next = false;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'{' => {
                open.push(Open::Object(None));
                key_next = true;
                at += 1;
            }
            b'[' => {
                open.push(Open::Array);
                at += 1;
            }
            b'}' | b']' => {
                open.pop();
                key_next = false;
                at += 1;
            }
            b',' => {
                key_next = matches!(open.last(), Some(Open::Object(_)));
                at += 1;
            }
            b':' => at += 1,
            b'"' => {
                let Some(end) = string_end(bytes, at + 1) else {
                    return false;
                };
                if key_next {
                    let key = &bytes[at + 1..end];
                    let Some(Open::Object(last)) = open.last_mut() else {
                        return false;
                    };
                    if key.contains(&b'\\') || last.is_some_and(|last| last >= key) {
                        return false;
                    }
                    *last = Some(key);
                    key_next = false;
                }
                at = end + 1;
            }
            b't' | b'n' => at += 4,
            b'f' => at += 5,
            b'-' | b'0'..=b'9' => {
                let length = bytes[at..]
                    .iter()
                    .take_while(|b| matches!(b, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                    .count();
                let number = &bytes[at..at + length];
                let exponent = number.iter().position(|&b| b == b'e' || b == b'E');
                if exponent.is_some_and(|e| number[e] == b'E' || !b"+-".contains(&number[e + 1])) {
                    return false;
                }
                at += length;
            }
            _ => return false,
        }
    }
    true
}

/// Where the string whose text starts at `start` ends at its closing
/// quote, if each escape in it is one `serde_json` writes: a short one,
/// or `\u00` and two lowercase digits for a control character without
/// one.
fn string_end(bytes: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match *bytes.get(at)? {
            b'"' => return Some(at),
            b'\\' => match *bytes.get(at + 1)? {
                b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => at += 2,
                b'u' => {
                    let [b'0', b'0', high @ b'0'..=b'1', low] = *bytes.get(at + 2..at + 6)? else {
                        return None;
                    };
                    let low = match low {
                        b'0'..=b'9' => low - b'0',
                        b'a'..=b'f' => low - b'a' + 10,
                        _ => return None,
                    };
                    let code = ((high - b'0') << 4) | low;
                    if matches!(code, 0x08 | 0x09 | 0x0a | 0x0c | 0x0d) {
                        return None;
                    }
                    at += 6;
                }
                _ => return None,
            },
            _ => at += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::EVENT_ONLY;
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    /// Apply `text` to `state` as a line and, on a copy, as text: the
    /// results and the states must match. Returns whether the text took
    /// the event decoded from it and was admitted.
    fn apply_both(state: &mut AuthoritativeState, text: &str) -> bool {
        let Ok(raw) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        let line = Bytes::from(format!("{text}\n"));
        let mut by_text = state.clone();
        let decoded = decode(text);
        if let Some((event, None)) = &decoded {
            let from_value = Event::deserialize(&raw).map(|event| format!("{event:?}"));
            assert_eq!(
                Ok(format!("{event:?}")),
                from_value.map_err(|e| e.to_string())
            );
        }
        let fast = decoded.is_some();
        // an append prepares from the line too, with the record it holds.
        let mut prepared = state.clone();
        let from_prepared = prepared
            .prepare_text(&raw, &line)
            .and_then(|event| prepared.apply_prepared(event));
        let from_text = by_text.apply_text(text, &line);
        let from_value = state.apply_line(&raw, &line);
        assert_eq!(from_text, from_value, "{text}");
        assert_eq!(from_prepared, from_value, "{text}");
        assert_eq!(format!("{by_text:?}"), format!("{state:?}"), "{text}");
        assert_eq!(format!("{prepared:?}"), format!("{state:?}"), "{text}");
        fast && from_value.is_ok()
    }

    /// Fold `text`, a record of a kind in [`EVENT_ONLY`], into copies of
    /// `state` with its JSON and with null for it: the results and states
    /// must match, as they do only when nothing reads the JSON. Returns
    /// whether it was admitted.
    fn fold_without_json(state: &AuthoritativeState, text: &str) -> bool {
        let Ok(raw) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        let kind = super::super::text(&raw, "type");
        let Ok(event) = Event::deserialize(&raw) else {
            return false;
        };
        if !EVENT_ONLY.contains(&kind) {
            return false;
        }
        let fold = |state: &mut AuthoritativeState, raw: &Value| {
            let prepared = state.prepare_event(raw, event.clone(), None)?;
            state.apply_prepared(prepared).map_err(|e| e.message)
        };
        let (mut with, mut without) = (state.clone(), state.clone());
        let result = fold(&mut with, &raw);
        assert_eq!(result, fold(&mut without, &Value::Null), "{text}");
        assert_eq!(format!("{with:?}"), format!("{without:?}"), "{text}");
        result.is_ok()
    }

    /// Records a fold at `state` may meet next, of the kinds that decode
    /// from text, admitted or not.
    fn probes(state: &AuthoritativeState, time: &str) -> Vec<String> {
        let seq = state.last_seq + 1;
        let turn = state.turn.clone().unwrap_or_default();
        let session = super::super::text(&state.session, "id");
        let base = state.view.label.as_ref().map_or(0, |label| label.through);
        let record = |kind: &str, key: &str, payload: Value| {
            let mut record = json!({"seq": seq, "time": time, "type": kind});
            if !key.is_empty() {
                record[key] = payload;
            }
            record.to_string()
        };
        let head = format!(r#"{{"seq":{seq},"time":"{time}","type":"#);
        let mut probes = vec![
            record(
                "prompt",
                "prompt",
                json!({"turn": turn, "instructions": "be brief \u{e9}\n", "scope": "system",
                    "tools": [{"name": "shell", "description": "run \"it\"\t",
                        "parameters": {"type": "object", "required": ["command"],
                            "properties": {"command": {"type": "string"}}}}]}),
            ),
            record("prompt", "prompt", json!({"turn": turn, "scope": "nope"})),
            record(
                "planning",
                "planning",
                json!({"enabled": true, "client": "c"}),
            ),
            record("planning", "planning", json!({"client": "c"})),
            record("meta", "meta", json!({"title": "t", "client": "c"})),
            record(
                "goal",
                "goal",
                json!({"id": "g1", "action": "set", "objective": "o"}),
            ),
            record("goal", "goal", json!({"id": "g1", "action": "pause"})),
            record(
                "observation",
                "observation",
                json!({"companion": crate::companion_id(session), "exchange": format!("x{seq}"),
                    "base": base, "through": state.view.source_seq(),
                    "label": {"title": "t", "state": "working"}, "milestones": []}),
            ),
            record("close", "", Value::Null),
            record(
                "close",
                "close",
                json!({"archive":{"expected_turn":"t1","keep_workspace":false}}),
            ),
            record("discard", "discard", json!({"input": "in1", "reason": "r"})),
            record(
                "decision",
                "decision",
                json!({"approval": "a", "approved": true}),
            ),
            record("answer", "answer", json!({"question": "q"})),
            record("future", "future", json!({"x": [1, 2.5]})),
            record("turn.start", "turn_start", json!({"id": format!("t{seq}")})),
            record(
                "input",
                "input",
                json!({"id": format!("in{seq}"), "text": "hi", "mode": "queue"}),
            ),
            // lenient fields drop what does not decode.
            record(
                "input",
                "input",
                json!({"id": format!("in{seq}"), "text": "hi", "mode": "queue",
                    "attachments": "bad", "review": 5, "voice": {"revision": -1}}),
            ),
            // a stray payload of another kind, with floats or raw JSON. Text
            // parses some floats as other numbers than a Value's text does.
            format!(
                r#"{head}"input","input":{{"id":"in{seq}","text":"x","mode":"queue"}},"message":{{"role":"user","call":{{"start":"{time}","usage":{{"cost_usd":9.979201547673599e-12}}}}}}}}"#
            ),
            format!(
                r#"{head}"input","input":{{"id":"in{seq}","text":"x","mode":"queue"}},"prompt":{{"tools":[{{"b":1,"a":2}}]}}}}"#
            ),
            // private tokens, plain and escaped.
            format!(
                r#"{head}"input","input":{{"id":"in{seq}","text":{{"$serde_json::private::Number":"1"}},"mode":"queue"}}}}"#
            ),
            format!(
                r#"{head}"input","input":{{"id":"in{seq}","text":"x","mode":"queue","resume":{{"\u0024serde_json::private::RawValue":"\"t\""}}}}}}"#
            ),
            format!(r#"{head}"input","input":{{"id":"in{seq}","text":"\u0041","mode":"queue"}}}}"#),
            // repeated, odd or missing sequence numbers and types.
            format!(r#"{{"seq":-0,"time":"{time}","type":"close"}}"#),
            format!(r#"{{"seq":{seq}.0,"time":"{time}","type":"close"}}"#),
            format!(r#"{{"seq":"{seq}","time":"{time}","type":"close"}}"#),
            format!(r#"{{"seq":1,"seq":{seq},"time":"{time}","type":"close"}}"#),
            format!(r#"{{"seq":{seq},"time":"{time}","type":"close","type":"close"}}"#),
            format!(r#"{{"seq":{seq},"time":"{time}","typ\u0065":"close"}}"#),
            format!(r#"{{"seq":{seq},"time":"{time}"}}"#),
            format!(r#"{{"seq":{seq},"time":"yesterday","type":"close"}}"#),
            format!(r#"[{seq},"{time}","close"]"#),
            format!(r#"[{seq},"{time}","future"]"#),
            "null".into(),
            "{}".into(),
        ];
        probes.extend(delegations(session).map(|d| record("delegation", "delegation", d)));
        probes.extend(prompts(&head, &turn));
        probes
    }

    /// The next observation `state` admits, with the call that made it.
    fn called_observation(state: &AuthoritativeState, time: &str) -> String {
        let label = state.view.label.as_ref();
        format!(
            r#"{{"seq":{seq},"time":"{time}","type":"observation","observation":{{"companion":"{companion}","exchange":"call{seq}","base":{},"through":{},"label":{{"title":"t","state":"working"}},"call":{{"model":"m","usage":{{"input_tokens":9,"cost_usd":7.038531e-26}}}}}}}}"#,
            label.map_or(0, |label| label.through),
            state.view.source_seq(),
            seq = state.last_seq + 1,
            companion = crate::companion_id(super::super::text(&state.session, "id")),
        )
    }

    /// Delegation changes of session `session`: a start refused and one
    /// admitted, and a pause.
    fn delegations(session: &str) -> [Value; 3] {
        let child = crate::child_id(session, "call_d");
        [
            json!({"action": "start", "child": "c"}),
            json!({"action": "start", "child": child, "call": "call_d", "task": "t",
                "permissions": "ask", "status": crate::DELEGATION_STARTING}),
            json!({"action": "pause", "child": "c"}),
        ]
    }

    /// Prompts of `turn` whose tool specifications are written as
    /// `serde_json` writes them and otherwise; `head` opens each record.
    fn prompts(head: &str, turn: &str) -> Vec<String> {
        let mut prompts = Vec::new();
        for tools in [
            r#"[{"a":2,"b":1}]"#,
            r#"[{"b":1,"a":2}]"#,
            r#"[{"a":1,"a":2}]"#,
            r#"[{"a":1}, {}]"#,
            r#"[ {"a":1}]"#,
            r#"[{"a":"\/"}]"#,
            r#"[{"a":"\u00e9"}]"#,
            r#"[{"a":"\u001f\n\"\\"}]"#,
            r#"[{"a":"\u001F"}]"#,
            r#"[{"a":"\u000a"}]"#,
            r#"[{"\u0061":1}]"#,
            r#"[{"a\n":1,"a\t":2}]"#,
            "[-0,1.50,1e+5,1e-5,0.30000000000000004]",
            "[1e5]",
            "[1E+5]",
            r#"[true,false,null,"",[],{},[[{"x":{}}]]]"#,
        ] {
            prompts.push(format!(
                r#"{head}"prompt","prompt":{{"turn":"{turn}","scope":"system","tools":{tools}}}}}"#
            ));
        }
        prompts
    }

    /// `record` changed in each way a damaged or crafted line could be.
    fn mutations(record: &Value) -> Vec<String> {
        let text = record.to_string();
        let seq = record["seq"].to_string();
        let mut texts = vec![
            text.replace(",\"", ", \""),
            text.replacen(&format!("\"seq\":{seq}"), "\"seq\":-0", 1),
            text.replacen(&format!("\"seq\":{seq}"), &format!("\"seq\":{seq}.0"), 1),
            text.replacen('{', r#"{"type":"close","#, 1),
        ];
        let odd = [
            "null",
            "1",
            "-0",
            "1.50",
            "\"x\"",
            "[]",
            "{}",
            r#"{"$serde_json::private::Number":"1"}"#,
            r#"{"$serde_json::private::RawValue":"{}"}"#,
        ];
        let Some(fields) = record.as_object() else {
            return texts;
        };
        for (key, value) in fields {
            for odd in odd {
                let mut changed = fields.clone();
                changed.insert(key.clone(), Value::Null);
                texts.push(Value::Object(changed).to_string().replacen(
                    &format!("\"{key}\":null"),
                    &format!("\"{key}\":{odd}"),
                    1,
                ));
            }
            let Some(inner) = value.as_object() else {
                continue;
            };
            for field in inner.keys() {
                for odd in odd {
                    let mut changed = record.clone();
                    changed[key][field] = json!("\u{1}");
                    texts.push(changed.to_string().replacen(r#""\u0001""#, odd, 1));
                }
            }
        }
        texts
    }

    #[test]
    fn text_and_values_fold_alike() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut admitted = BTreeMap::<String, usize>::new();
        // the event-only kinds admitted without their JSON.
        let mut bare = BTreeMap::<String, usize>::new();
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let mut state = AuthoritativeState::default();
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let record: Value = serde_json::from_str(line).unwrap();
                let time = super::super::text(&record, "time").to_owned();
                let kind = super::super::text(&record, "type").to_owned();
                if state.last_seq > 0 {
                    for probe in probes(&state, &time) {
                        let kind = serde_json::from_str::<Value>(&probe).unwrap()["type"].clone();
                        if apply_both(&mut state.clone(), &probe) {
                            *admitted.entry(kind.to_string()).or_default() += 1;
                        }
                        if fold_without_json(&state, &probe) {
                            let kind = kind.as_str().unwrap_or_default().to_owned();
                            *bare.entry(kind).or_default() += 1;
                        }
                    }
                    // an audit of a goal set before it, its verdict's floats
                    // written many ways.
                    let mut goal = state.clone();
                    let seq = state.last_seq + 1;
                    let set = json!({"seq": seq, "time": time, "type": "goal",
                        "goal": {"id": "g1", "action": "set", "objective": "o"}});
                    if apply_both(&mut goal, &set.to_string()) {
                        let audit = format!(
                            r#"{{"seq":{},"time":"{time}","type":"goal","goal":{{"id":"g1","action":"audit","verdict":{{"verdict":"uncertain","confidence":7.038531e-26,"probabilities":{{"a":1e-07,"b":1.50}},"gap_confidence":1E2}}}}}}"#,
                            seq + 1
                        );
                        if apply_both(&mut goal, &audit) {
                            *admitted.entry("goal audit".into()).or_default() += 1;
                        }
                    }
                    // an observation with its call, the cost a float that
                    // text and a `Value` could read apart.
                    let observation = called_observation(&state, &time);
                    let mut called = state.clone();
                    assert!(!apply_both(&mut called, &observation), "decoded from text");
                    if called.last_seq == seq {
                        assert_eq!(called.view.companion_usage.calls, 1);
                        *admitted.entry("observation call".into()).or_default() += 1;
                    }
                }
                if EVENT_ONLY.contains(&kind.as_str()) {
                    for text in mutations(&record) {
                        apply_both(&mut state.clone(), &text);
                        fold_without_json(&state, &text);
                    }
                }
                if fold_without_json(&state, line) {
                    *bare.entry(kind.clone()).or_default() += 1;
                }
                if apply_both(&mut state, line) {
                    *admitted.entry(format!("{kind} fixture")).or_default() += 1;
                }
            }
        }
        // each kind that decodes from text did, and was admitted.
        for kind in [
            "\"prompt\"",
            "\"planning\"",
            "\"meta\"",
            "\"goal\"",
            "\"observation\"",
            "observation call",
            "\"turn.start\"",
            "\"input\"",
            "input fixture",
            "turn.start fixture",
            "decision fixture",
            "answer fixture",
            "discard fixture",
        ] {
            assert!(admitted.contains_key(kind), "{kind}: {admitted:?}");
        }
        for kind in EVENT_ONLY {
            assert!(bare.contains_key(*kind), "{kind}: {bare:?}");
        }
    }

    #[test]
    fn a_record_ending_in_its_type_reads_as_a_value_does() {
        for text in [
            r#"{"seq":1,"type":"message"}"#,
            "{\"seq\":1,\"type\":\"message\"} \r\n",
            r#"{"type":"close"}"#,
            r#"{"type":"close","type":"message"}"#,
            r#"{"seq":1,"type":"mess\"age"}"#,
            r#"{"seq":1,"type":"mess\u0061ge"}"#,
            r#"{"seq":1,"typ\u0065":"message"}"#,
            r#"{"seq":1,"type" :"message"}"#,
            r#"{"seq":1,"type":"message" }"#,
            r#"{"a":{"type":"message"}}"#,
            r#"{"a":"\",\"type\":\"message"}"#,
            r#"{"a":"\\","type":"message"}"#,
            r#"{"seq":1,"type":""}"#,
            r#"{"type":1}"#,
            r#"[{"type":"message"}]"#,
        ] {
            let value: Value = serde_json::from_str(text).unwrap();
            if let Some(kind) = last_kind(text) {
                assert_eq!(value["type"], kind, "{text}");
            }
        }
        assert_eq!(last_kind(r#"{"seq":1,"type":"message"}"#), Some("message"));
        assert_eq!(last_kind(r#"{"a":"\\","type":"x"}"#), Some("x"));
        assert_eq!(last_kind(r#"{"a":{"type":"message"}}"#), None);
        assert_eq!(last_kind(r#"{"a":"\",\"type\":\"message"}"#), None);
    }

    #[test]
    fn canonical_json_is_what_serde_json_writes() {
        for (text, expected) in [
            (r#"{"a":2,"b":1}"#, true),
            (
                r#"[-0,1.50,1e+5,1e-5,"\u001f\n\"\\","é",{"":{"a":[]}}]"#,
                true,
            ),
            ("[true,false,null]", true),
            (r#"{"a":"\/"}"#, false),
            // a Value sorts these keys.
            (r#"{"b":1,"a":2}"#, false),
            (r#"{"a":1,"a":1}"#, false),
            ("[1E+5]", false),
            ("[1e5]", false),
            ("[ 1]", false),
            (r#"{"a" :1}"#, false),
            (r#"["\u00e9"]"#, false),
            (r#"["\u000a"]"#, false),
            (r#"["\u001F"]"#, false),
            (r#"{"\u0061":1}"#, false),
            // escaped keys are refused even when written alike.
            (r#"{"a\n":1,"a\t":2}"#, false),
        ] {
            assert_eq!(canonical(text), expected, "{text}");
            if expected {
                let written = serde_json::from_str::<Value>(text).unwrap().to_string();
                assert_eq!(written, text);
            }
        }
    }
}
