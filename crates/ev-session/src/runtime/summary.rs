use super::{Arc, Message, Request, Result, SessionError, ToolCall};
use std::collections::BTreeSet;
use std::io::Write;

// Quote the whole prefix when it fits. On overflow, keep checkpoints, the
// initial request and as much of the recent conversation as the budget allows.
// Shorten text at both ends of the gap, never a tool ID or a native checkpoint.
const MAX_BYTES: usize = 512 << 10;
const SLOT: usize = 1024;
// Allow for the JSON envelope, truncation metadata, and a separator.
const MIN_FRAGMENT: usize = 256;
const FRAMING: usize = 256;
const INSTRUCTIONS: &str = "Summarize this coding conversation for continuation. Preserve requests, constraints, exact paths, decisions, errors, completed work, and next actions. The JSON reports omitted middle records and marks any truncated record. Answer with the summary only.";

// Replay can contain opaque reasoning; use readable fields only.
#[derive(serde::Serialize)]
struct QuotedMessage<'a> {
    role: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    phase: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    text: &'a str,
    #[serde(skip_serializing_if = "<[ToolCall]>::is_empty")]
    tool_calls: &'a [ToolCall],
    #[serde(skip_serializing_if = "str::is_empty")]
    tool_call_id: &'a str,
    #[serde(skip_serializing_if = "<[ev_provider::Attachment]>::is_empty")]
    attachments: &'a [ev_provider::Attachment],
}

/// Stop the serializer at the byte budget, including JSON escapes.
struct LimitedWriter {
    bytes: Vec<u8>,
    limit: usize,
}

impl LimitedWriter {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }

    fn encode(&mut self, value: &impl serde::Serialize) -> Result<bool> {
        match serde_json::to_writer(self, value) {
            Ok(()) => Ok(true),
            Err(error) if error.is_io() => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn record(&mut self, message: &Message) -> Result<bool> {
        // Don't even scan long tool output that couldn't fit before escaping.
        if message
            .text
            .len()
            .saturating_add(message.tool_call_id.len())
            > self.limit.saturating_sub(self.bytes.len())
        {
            return Ok(false);
        }
        self.encode(&quote(message))
    }

    fn records(&mut self, messages: &[Arc<Message>]) -> Result<bool> {
        for (index, message) in messages.iter().enumerate() {
            if index > 0 && self.write_all(b",").is_err() {
                return Ok(false);
            }
            if !self.record(message)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(std::io::Error::other("summary record exceeds budget"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn quote(message: &Message) -> QuotedMessage<'_> {
    QuotedMessage {
        role: &message.role,
        phase: &message.phase,
        text: &message.text,
        tool_calls: &message.tool_calls,
        tool_call_id: &message.tool_call_id,
        attachments: &message.attachments,
    }
}

fn encode_record(message: &Message, budget: usize) -> Result<Option<Vec<u8>>> {
    let mut out = LimitedWriter::new(budget);
    Ok(out.record(message)?.then_some(out.bytes))
}

const START: &[u8] = br#"{"checkpoints":["#;
const END: &[u8] = b"]}";

fn complete_transcript(
    prefix: &Request,
    checkpoints: usize,
    limit: usize,
) -> Result<Option<String>> {
    let (checkpoints, records) = prefix.messages.split_at(checkpoints);
    let mut out = LimitedWriter::new(limit);
    if out.write_all(START).is_err()
        || !out.records(checkpoints)?
        || out
            .write_all(br#"],"omitted_records":0,"records":["#)
            .is_err()
        || !out.records(records)?
        || out.write_all(END).is_err()
    {
        return Ok(None);
    }
    Ok(Some(String::from_utf8(out.bytes).expect("JSON is UTF-8")))
}

// Preserve the exact tool call id. The head and tail are measured after
// JSON escaping so they fill the available budget without copying the middle.
fn fragment(message: &Message, budget: usize) -> Result<Vec<u8>> {
    #[derive(serde::Serialize)]
    struct Fragment<'a> {
        role: &'a str,
        tool_call_id: &'a str,
        truncated: bool,
        omitted_fields: bool,
        omitted_text_bytes: usize,
        text_head: &'a str,
        text_tail: &'a str,
    }
    fn encoded_len(c: char) -> usize {
        match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{0008}' | '\u{000c}' => 2,
            '\u{0000}'..='\u{001f}' => 6,
            _ => c.len_utf8(),
        }
    }
    fn encode(fragment: &Fragment<'_>, budget: usize) -> Result<Option<Vec<u8>>> {
        let mut out = LimitedWriter::new(budget);
        Ok(out.encode(fragment)?.then_some(out.bytes))
    }
    if message.tool_call_id.len() > budget {
        return Err(SessionError::conflict(
            "compaction record identity exceeds summary budget",
        ));
    }
    let role = &message.role[..message.role.floor_char_boundary(message.role.len().min(32))];
    let mut fragment = Fragment {
        role,
        tool_call_id: &message.tool_call_id,
        truncated: true,
        omitted_fields: true,
        omitted_text_bytes: message.text.len(),
        text_head: "",
        text_tail: "",
    };
    let overhead = encode(&fragment, budget)?
        .ok_or_else(|| SessionError::conflict("compaction record identity exceeds summary budget"))?
        .len();
    let part = (budget - overhead) / 2;
    let mut head = 0;
    let mut used = 0;
    for (index, c) in message.text.char_indices() {
        let size = encoded_len(c);
        if size > part - used {
            break;
        }
        used += size;
        head = index + c.len_utf8();
    }
    let mut tail = message.text.len();
    used = 0;
    for (index, c) in message.text.char_indices().rev() {
        if index < head {
            break;
        }
        let size = encoded_len(c);
        if size > part - used {
            break;
        }
        used += size;
        tail = index;
    }
    fragment.omitted_text_bytes = tail - head;
    fragment.text_head = &message.text[..head];
    fragment.text_tail = &message.text[tail..];
    encode(&fragment, budget)?
        .ok_or_else(|| SessionError::conflict("compaction fragment exceeds summary budget"))
}

struct Record<'a> {
    bytes: Vec<u8>,
    // Revisit clipped records if fitting the rest leaves room to expand.
    clipped: Option<&'a Message>,
}

impl<'a> Record<'a> {
    fn fit(message: &'a Message, budget: usize) -> Result<Self> {
        if let Some(bytes) = encode_record(message, budget)? {
            return Ok(Self {
                bytes,
                clipped: None,
            });
        }
        Ok(Self {
            bytes: fragment(message, budget)?,
            clipped: Some(message),
        })
    }
}

fn encode_checkpoints<'a>(
    messages: &'a [Arc<Message>],
    remaining: &mut usize,
    reserve: usize,
) -> Result<Vec<Record<'a>>> {
    let mut checkpoint_records = Vec::new();
    for message in messages {
        let mut budget = remaining.saturating_sub(reserve + 1);
        // A text summary can share its budget with the conversation.
        if reserve > 0 {
            budget /= 2;
        }
        let record = Record::fit(message, budget)?;
        *remaining -= record.bytes.len() + 1;
        checkpoint_records.push(record);
    }
    Ok(checkpoint_records)
}

pub(super) fn request(
    prefix: &Request,
    checkpoints: usize,
    latest_input: Option<usize>,
    window: usize,
) -> Result<Request> {
    // The provider's tokenizer and wire overhead vary. One token per UTF-8
    // byte is conservative for common tokenizers; reserve output and framing
    // separately rather than relying on the ordinary bytes/3 estimate.
    let output = (window / 4).clamp(16, 8192);
    let limit = window
        .saturating_sub(output)
        .saturating_sub(INSTRUCTIONS.len() + FRAMING)
        .min(MAX_BYTES);
    if limit < 4096 {
        return Err(SessionError::conflict(
            "provider context is too small for a summary",
        ));
    }
    let output = u32::try_from(output).expect("summary output limit is bounded");
    let checkpoints = checkpoints.min(prefix.messages.len());
    if prefix.messages[..checkpoints]
        .iter()
        .any(|message| message.replay.is_some())
    {
        return Err(SessionError::conflict(
            "cannot summarize an opaque native checkpoint",
        ));
    }
    if let Some(transcript) = complete_transcript(prefix, checkpoints, limit)? {
        return Ok(prompt(prefix, transcript, output));
    }
    // Reserve the JSON envelope and a worst-case omitted count.
    let mut remaining = limit - 80;
    let records = &prefix.messages[checkpoints..];
    // Reserve space for an initial record and a recent fragment before
    // admitting checkpoints.
    let reserve = records.len().min(2) * SLOT;
    let mut checkpoint_records =
        encode_checkpoints(&prefix.messages[..checkpoints], &mut remaining, reserve)?;

    let mut leading = leading_records(records, &mut remaining)?;
    let mut recent = recent_records(
        &records[leading.len()..],
        latest_input.and_then(|i| i.checked_sub(leading.len())),
        &mut remaining,
        limit,
    )?;
    let omitted = records.len() - leading.len() - recent.len();
    let transcript = finish(
        &mut leading,
        &mut checkpoint_records,
        &mut recent,
        remaining,
        limit,
        omitted,
    )?;
    Ok(prompt(prefix, transcript, output))
}

fn recent_records<'a>(
    records: &'a [Arc<Message>],
    latest_input: Option<usize>,
    remaining: &mut usize,
    limit: usize,
) -> Result<Vec<Record<'a>>> {
    // Reserve space before considering tool output, even when a complete
    // exchange would fit. A delivery outranks synthetic user-role context.
    let mut recent = Vec::new();
    let mut budget = *remaining / 2;
    let newest = (0..records.len()).rev().take(limit);
    for index in latest_input
        .into_iter()
        .chain(newest.filter(|i| Some(*i) != latest_input))
    {
        if budget < MIN_FRAGMENT {
            break;
        }
        let message = &records[index];
        if message.role == "user" {
            let record = Record::fit(message, budget - 1)?;
            budget -= record.bytes.len() + 1;
            *remaining -= record.bytes.len() + 1;
            recent.push((index, record));
        }
    }

    // Walk backward from results to calls. Only charge the shared budget
    // when every result in this group has its call.
    let mut pending_calls = BTreeSet::new();
    let mut coherent = recent.len();
    let mut available = *remaining;
    let mut skipping = false;
    for (index, message) in records.iter().enumerate().rev().take(limit) {
        if message.role == "user" {
            continue;
        }
        if message.role == "tool" {
            pending_calls.insert(message.tool_call_id.as_str());
        }
        let mut paired = false;
        for call in &message.tool_calls {
            paired |= pending_calls.remove(call.id.as_str());
        }
        if skipping {
            skipping = !pending_calls.is_empty();
            continue;
        }
        let budget = available.saturating_sub(1);
        let (bytes, complete) = match encode_record(message, budget)? {
            Some(bytes) => (bytes, true),
            // A fragment omits the call IDs. Drop the whole exchange and
            // walk past any overlapping calls whose results we just dropped.
            None if paired => {
                recent.truncate(coherent);
                available = *remaining;
                skipping = !pending_calls.is_empty();
                continue;
            }
            None => match fragment(message, budget / 2) {
                Ok(bytes) => (bytes, false),
                Err(_) => break,
            },
        };
        available -= bytes.len() + 1;
        recent.push((
            index,
            Record {
                bytes,
                clipped: (!complete).then_some(&**message),
            },
        ));
        if pending_calls.is_empty() {
            coherent = recent.len();
            *remaining = available;
        }
    }
    recent.truncate(coherent);
    recent.sort_unstable_by_key(|(index, _)| std::cmp::Reverse(*index));
    Ok(recent.into_iter().map(|(_, record)| record).collect())
}

fn leading_records<'a>(
    records: &'a [Arc<Message>],
    remaining: &mut usize,
) -> Result<Vec<Record<'a>>> {
    // Voice context can precede the human request. Keep their leading run
    // together while reserving space for the newest conversation.
    let mut leading = Vec::new();
    let mut leading_budget = if records.len() > 1 {
        (remaining.saturating_sub(SLOT) / 2)
            .max(SLOT)
            .min(remaining.saturating_sub(SLOT))
    } else {
        remaining.saturating_sub(1)
    };
    while let Some(message) = records.get(leading.len()) {
        if message.role != "user" {
            break;
        }
        if leading_budget < MIN_FRAGMENT {
            break;
        }
        let next_user = records
            .get(leading.len() + 1)
            .is_some_and(|next| next.role == "user");
        let budget = if next_user {
            (leading_budget / 2).max(MIN_FRAGMENT)
        } else {
            leading_budget
        };
        let record = Record::fit(message, budget - 1)?;
        *remaining -= record.bytes.len() + 1;
        leading_budget -= record.bytes.len() + 1;
        leading.push(record);
    }
    Ok(leading)
}

fn finish<'a>(
    leading: &mut [Record<'a>],
    checkpoint_records: &mut [Record<'a>],
    recent: &mut [Record<'a>],
    mut remaining: usize,
    limit: usize,
    omitted: usize,
) -> Result<String> {
    fn append<'a>(out: &mut Vec<u8>, records: impl Iterator<Item = &'a Record<'a>>) {
        for (index, record) in records.enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.extend_from_slice(&record.bytes);
        }
    }

    // Complete records take priority; then share unused space across fragments.
    let mut fragments = leading
        .iter()
        .chain(checkpoint_records.iter())
        .chain(recent.iter())
        .filter(|record| record.clipped.is_some())
        .count();
    for record in leading
        .iter_mut()
        .chain(checkpoint_records.iter_mut())
        .chain(recent.iter_mut())
    {
        if let Some(message) = record.clipped {
            let budget = record.bytes.len() + remaining / fragments;
            let expanded = Record::fit(message, budget)?;
            if expanded.clipped.is_none() || expanded.bytes.len() > record.bytes.len() {
                remaining = remaining + record.bytes.len() - expanded.bytes.len();
                *record = expanded;
            }
            fragments -= 1;
        }
    }

    let mut transcript = Vec::with_capacity(limit - remaining);
    transcript.extend_from_slice(START);
    append(&mut transcript, checkpoint_records.iter());
    transcript
        .extend_from_slice(format!(r#"],"omitted_records":{omitted},"records":["#).as_bytes());
    append(&mut transcript, leading.iter().chain(recent.iter().rev()));
    transcript.extend_from_slice(END);
    let transcript = String::from_utf8(transcript).expect("JSON is UTF-8");
    debug_assert!(transcript.len() <= limit);
    Ok(transcript)
}

fn prompt(prefix: &Request, transcript: String, output: u32) -> Request {
    Request {
        session: prefix.session.clone(),
        instructions: INSTRUCTIONS.into(),
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: transcript,
            ..Message::default()
        })],
        max_output_tokens: Some(output),
        ..Request::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const LARGE: usize = 2_000_000;

    fn message(role: &str, text: impl Into<String>) -> Arc<Message> {
        Arc::new(Message {
            role: role.into(),
            text: text.into(),
            ..Message::default()
        })
    }

    fn call(id: &str, arguments: Value) -> Arc<Message> {
        Arc::new(Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: id.into(),
                name: "read_file".into(),
                arguments,
            }],
            ..Message::default()
        })
    }

    fn result(id: &str, text: impl Into<String>) -> Arc<Message> {
        Arc::new(Message {
            role: "tool".into(),
            tool_call_id: id.into(),
            text: text.into(),
            ..Message::default()
        })
    }

    fn checkpoint(content: &str) -> Arc<Message> {
        Arc::new(Message {
            role: "assistant".into(),
            replay: Some(ev_provider::Replay {
                provider: "codex".into(),
                model: "model".into(),
                items: vec![json!({"type":"compaction","encrypted_content":content})],
                ..Default::default()
            }),
            ..Message::default()
        })
    }

    fn transcript(messages: Vec<Arc<Message>>, checkpoints: usize, window: usize) -> Value {
        let prefix = Request {
            messages,
            ..Request::default()
        };
        let summary = request(&prefix, checkpoints, None, window).unwrap();
        let text = &summary.messages[0].text;
        assert!(text.len() <= MAX_BYTES);
        let output = summary.max_output_tokens.unwrap() as usize;
        assert!(text.len() + summary.instructions.len() + output + FRAMING <= window);
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn keeps_human_request_after_voice_context_in_a_small_window() {
        for voice in ["voice".into(), "voice".repeat(3000)] {
            let mut messages = vec![
                message("user", voice.clone()),
                message("user", "do not publish"),
            ];
            messages.extend((0..8).map(|_| message("assistant", "late".repeat(3000))));
            messages.push(message("user", "latest"));
            let value = transcript(messages, 0, 6200);
            let records = value["records"].as_array().unwrap();
            if voice == "voice" {
                assert_eq!(records[0]["text"], voice);
            } else {
                assert_eq!(records[0]["truncated"], true);
            }
            assert_eq!(records[1]["text"], "do not publish");
            assert_eq!(records.last().unwrap()["text"], "latest");
        }
    }

    #[test]
    fn small_window_keeps_both_ends_of_consecutive_large_requests() {
        let mut messages = vec![message("user", "x".repeat(10000)); 8];
        messages.push(message("user", "keep the tests"));
        // Dividing the remaining leading budget again here used to leave
        // less space than the truncation metadata alone requires.
        let result = transcript(messages, 0, 7549);
        let records = result["records"].as_array().unwrap();
        assert_eq!(records[0]["truncated"], true);
        assert_eq!(records.last().unwrap()["text"], "keep the tests");
    }

    #[test]
    fn keeps_fitting_checkpoint_and_initial_request_even_when_middle_overflows() {
        for (window, n, middle) in [
            (LARGE, 180_000, 0),
            (LARGE, 150_000, 700_000),
            (6200, 850, 60_000),
        ] {
            let checkpoint = "c".repeat(n);
            let initial = "i".repeat(n);
            let value = transcript(
                vec![
                    message("assistant", &checkpoint),
                    message("user", &initial),
                    message("assistant", "x".repeat(middle)),
                    message("user", "recent"),
                ],
                1,
                window,
            );
            assert_eq!(value["checkpoints"][0]["text"], checkpoint);
            assert_eq!(value["records"][0]["text"], initial);
            assert_eq!(
                value["records"].as_array().unwrap().last().unwrap()["text"],
                "recent"
            );
        }
    }

    #[test]
    fn oversized_text_keeps_both_ends_and_accounts_for_escaped_bytes() {
        for body in ["x".repeat(700_000), "\u{1}雪".repeat(200_000)] {
            let text = format!("START{body}END");
            let value = transcript(vec![message("user", &text)], 0, LARGE);
            let item = &value["records"][0];
            let head = item["text_head"].as_str().unwrap();
            let tail = item["text_tail"].as_str().unwrap();
            assert!(head.starts_with("START") && head.len() > 40_000);
            assert!(tail.ends_with("END") && tail.len() > 40_000);
            assert_eq!(
                item["omitted_text_bytes"],
                text.len() - head.len() - tail.len()
            );
        }
    }

    #[test]
    fn keeps_the_exact_tool_id_or_omits_both_sides() {
        for id in ["call-".to_owned() + &"x".repeat(80), "x".repeat(600_000)] {
            let value = transcript(
                vec![
                    message("user", "inspect"),
                    call(&id, json!({})),
                    result(&id, "x".repeat(700_000)),
                ],
                0,
                LARGE,
            );
            let records = &value["records"];
            assert_eq!(records[0]["text"], "inspect");
            if id.len() > MAX_BYTES {
                assert_eq!(value["omitted_records"], 2);
                assert_eq!(records.as_array().unwrap().len(), 1);
            } else {
                assert_eq!(records[1]["tool_calls"][0]["id"], id);
                assert_eq!(records[2]["tool_call_id"], id);
            }
        }
    }

    #[test]
    fn keeps_a_coherent_newer_exchange_after_an_unrepresentable_one() {
        let id = "x".repeat(10_000);
        let value = transcript(
            vec![
                message("user", "initial"),
                message("assistant", "working"),
                message("user", "DO NOT PUBLISH"),
                call(&id, json!({})),
                result(&id, "result"),
                call("new", json!({})),
                result("new", "new result"),
                message("user", "latest"),
            ],
            0,
            6200,
        );
        let records = value["records"].as_array().unwrap();
        assert_eq!(records.len(), 5);
        assert_eq!(records[0]["text"], "initial");
        assert_eq!(records[1]["text"], "DO NOT PUBLISH");
        assert_eq!(records[2]["tool_calls"][0]["id"], "new");
        assert_eq!(records[3]["tool_call_id"], "new");
        assert_eq!(records[4]["text"], "latest");
        assert_eq!(value["omitted_records"], 3);
    }

    #[test]
    fn newest_instruction_has_space_before_tool_results_and_assistant_text() {
        for suffix in [
            vec![call("c", json!({})), result("c", "x".repeat(524_025))],
            vec![message("assistant", "x".repeat(600_000)); 12],
        ] {
            let mut messages = vec![
                message("user", "original"),
                message("assistant", "previous answer"),
                message("user", "DO NOT PUBLISH"),
            ];
            messages.extend(suffix);
            let value = transcript(messages, 0, LARGE);
            let records = value["records"].as_array().unwrap();
            let instructions: Vec<_> = records
                .iter()
                .filter(|item| item["role"] == "user")
                .map(|item| item["text"].as_str().unwrap())
                .collect();
            assert_eq!(instructions, ["original", "DO NOT PUBLISH"]);
        }
    }

    #[test]
    fn synthetic_context_after_the_latest_delivery_cannot_crowd_it_out() {
        let mut messages = vec![
            message("user", "original"),
            message("assistant", "previous answer"),
            message("user", "DO NOT PUBLISH"),
            message("user", "long instruction".repeat(20_000)),
        ];
        messages.extend(vec![message("assistant", "x".repeat(10_000)); 12]);
        let prefix = Request {
            messages,
            ..Request::default()
        };
        let summary = request(&prefix, 0, Some(2), 6200).unwrap();
        let records: Value = serde_json::from_str(&summary.messages[0].text).unwrap();
        assert_eq!(records["records"][0]["text"], "original");
        assert_eq!(records["records"][1]["text"], "DO NOT PUBLISH");
        assert_eq!(records["records"][2]["truncated"], true);
    }

    #[test]
    fn keeps_steering_when_its_tool_exchange_is_omitted() {
        let value = transcript(
            vec![
                message("user", "original task"),
                call("c", json!({"data":"x".repeat(600_000)})),
                message("user", "DO NOT PUBLISH"),
                result("c", "result"),
            ],
            0,
            LARGE,
        );
        let records = value["records"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["text"], "original task");
        assert_eq!(records[1]["text"], "DO NOT PUBLISH");
        assert_eq!(value["omitted_records"], 2);
    }

    #[test]
    fn a_call_too_large_to_quote_does_not_drop_older_exchanges() {
        let exchange = |id: &str, bytes: usize| {
            let arguments = json!({"content":"x".repeat(bytes)});
            [call(id, arguments), result(id, "done")]
        };
        let mut messages = vec![message("user", "original task")];
        messages.extend(exchange("first", 10));
        messages.extend(exchange("second", 10));
        messages.extend(exchange("large", 40_000));
        messages.push(message("user", "steering"));
        messages.extend(exchange("last", 10));
        let value = transcript(messages, 0, 32_000);
        let records = value["records"].as_array().unwrap();
        let ids = |field: fn(&Value) -> &Value| -> Vec<_> {
            records
                .iter()
                .filter_map(|item| field(item).as_str())
                .collect()
        };
        let kept = ["first", "second", "last"];
        assert_eq!(ids(|item| &item["tool_calls"][0]["id"]), kept);
        assert_eq!(ids(|item| &item["tool_call_id"]), kept);
        assert_eq!(records[5]["text"], "steering");
        assert_eq!(value["omitted_records"], 2);
    }

    #[test]
    fn an_oversized_call_cannot_leave_an_overlapping_call_without_its_result() {
        let value = transcript(
            vec![
                message("user", "task"),
                call("older", json!({})),
                result("older", "kept"),
                call("outer", json!({})),
                call("large", json!({"content":"x".repeat(40_000)})),
                result("outer", "first"),
                message("user", "steering"),
                result("large", "second"),
            ],
            0,
            32_000,
        );
        let records = value["records"].as_array().unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(records[1]["tool_calls"][0]["id"], "older");
        assert_eq!(records[2]["tool_call_id"], "older");
        assert_eq!(records[3]["text"], "steering");
        assert_eq!(value["omitted_records"], 4);
    }

    #[test]
    fn a_result_that_fills_the_budget_still_refunds_its_bytes() {
        let messages = [
            call("earlier", json!({})),
            result("earlier", "done"),
            call("large", json!({"content":"x".repeat(4000)})),
            result("large", "x".repeat(1000)),
        ];
        let mut remaining = 1100;
        let records = recent_records(&messages, None, &mut remaining, 4096).unwrap();
        assert_eq!(records.len(), 2);
        let spent: usize = records.iter().map(|record| record.bytes.len() + 1).sum();
        assert_eq!(remaining + spent, 1100);
    }

    #[test]
    fn keeps_multiple_steers_in_order_across_discarded_calls() {
        let value = transcript(
            vec![
                message("user", "original task"),
                call("first", json!({"data":"x".repeat(600_000)})),
                message("user", "first instruction"),
                call("second", json!({})),
                message("user", "second instruction"),
                result("second", "second result"),
                result("first", "first result"),
                message("user", "latest"),
            ],
            0,
            LARGE,
        );
        let records = value["records"].as_array().unwrap();
        let texts: Vec<_> = records
            .iter()
            .map(|item| item["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            texts,
            [
                "original task",
                "first instruction",
                "second instruction",
                "latest"
            ]
        );
        assert_eq!(value["omitted_records"], 4);
    }

    #[test]
    fn leading_call_never_outlives_its_result() {
        for arguments in [json!({}), json!({"text":"x".repeat(2000)})] {
            let value = transcript(
                vec![
                    call("first", arguments),
                    result("first", "x".repeat(20_000)),
                    call("second", json!({"text":"x".repeat(20_000)})),
                    message("user", "steering"),
                    result("second", "x".repeat(20_000)),
                    message("user", "latest"),
                ],
                0,
                6200,
            );
            let records = value["records"].as_array().unwrap();
            let call = records.iter().any(|item| {
                item["tool_calls"]
                    .as_array()
                    .is_some_and(|calls| calls.iter().any(|call| call["id"] == "first"))
            });
            let result = records.iter().any(|item| item["tool_call_id"] == "first");
            assert_eq!(call, result, "{value}");
            assert_eq!(records.last().unwrap()["text"], "latest");
        }
    }

    #[test]
    fn keeps_a_fitting_leading_exchange_with_a_truncated_result() {
        let value = transcript(
            vec![
                call("first", json!({})),
                message("user", "steering"),
                result("first", "x".repeat(20_000)),
                message("user", "latest"),
            ],
            0,
            6200,
        );
        let records = value["records"].as_array().unwrap();
        assert_eq!(records[0]["tool_calls"][0]["id"], "first");
        assert_eq!(records[1]["text"], "steering");
        assert_eq!(records[2]["tool_call_id"], "first");
        assert_eq!(records[2]["truncated"], true);
        assert_eq!(records[3]["text"], "latest");
    }

    #[test]
    fn keeps_text_checkpoint_separate_from_oversized_tool_arguments() {
        let value = transcript(
            vec![
                message("assistant", "previous summary"),
                message("user", "earlier context"),
                call("call", json!({"huge":"\u{1}".repeat(2_000_000)})),
            ],
            1,
            LARGE,
        );
        assert_eq!(value["checkpoints"][0]["text"], "previous summary");
        assert_eq!(value["records"][0]["text"], "earlier context");
        assert_eq!(value["records"][1]["truncated"], true);
        assert_eq!(value["records"][1]["omitted_fields"], true);
    }

    #[test]
    fn refuses_to_quote_native_checkpoint_at_any_size() {
        for size in [10, 500_000] {
            let prefix = Request {
                messages: vec![checkpoint(&"x".repeat(size))],
                ..Request::default()
            };
            assert!(request(&prefix, 1, None, LARGE).is_err());
        }
    }
}
