//! A session's journal line by line, and what each model request had of it.
//!
//! Contract: [`JournalReader`] folds pages of exact lines with the server's
//! own fold, off the UI's thread, and hands over what each page adds.
//! [`Journal`] keeps those additions: extending it moves them, and a mark
//! compares integers, so neither reads a line again. Every line has one
//! entry, whatever its type. Nothing is guessed: a line the fold refuses
//! ends what is known, and [`Journal::unsure`] says so.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use ev_protocol::authority::{RequestIndex, RequestSpan};
use ev_protocol::{Time, Usage};
use serde_json::Value;

/// The most characters of a line's summary.
const SUMMARY: usize = 200;

/// One line of the journal.
#[derive(Clone, Debug)]
pub struct JournalLine {
    pub seq: u64,
    pub time: Time,
    /// The turn it is in, or the last before it; 0 before the first.
    pub turn: u32,
    /// The record's type as stored, and what kind of message it is.
    pub kind: Arc<str>,
    pub summary: Arc<str>,
    /// The line as stored, without its newline.
    pub text: Bytes,
    /// What it is in the conversation as: empty when it is in none.
    pub records: Range<u32>,
    pub role: Role,
    /// What a request with this line gets from it, in order.
    pub parts: Box<[Part]>,
    /// The skill whose text the line has.
    skill: Option<Box<str>>,
    /// The model that a reply's reasoning goes back to.
    reasoner: Option<Box<str>>,
    /// The input it is, or that it delivers.
    input: Option<Box<str>>,
    /// What a search looks in, in lower case: made with the line, so that a
    /// keystroke parses nothing.
    words: Box<str>,
}

const REASONING: &str = "Reasoning";
const SEALED: &str = "sealed: only the provider can read it";

/// How a line reaches the model, when it is not a record itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// It does not: the app's own bookkeeping.
    Own,
    /// It is a message, or a notice that is sent as one.
    Record,
    /// Its text is written into the instructions, in part.
    Source,
    /// The instructions and the tools.
    Prompt,
    /// The prompt of a call beside the conversation.
    OtherPrompt,
    /// It stands for the records before its start.
    Checkpoint,
    /// It sets the effort from this record on.
    Effort(u32),
    /// An input the turn delivers as a message of its own.
    Input,
    /// A command the reader ran.
    Shell,
}

/// The part of a request that a line's text is in.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Instructions,
    Tools,
    Messages,
}

#[derive(Clone, Debug)]
pub struct Part {
    pub group: Group,
    pub label: Box<str>,
    pub detail: Box<str>,
    /// The bytes of its text.
    pub bytes: u32,
}

/// One request to the model that got a reply.
#[derive(Clone, Debug)]
pub struct ModelRequest {
    /// The line of the reply.
    pub reply: u64,
    pub turn: u32,
    pub records: Range<u32>,
    pub prompt: Option<u64>,
    pub checkpoint: Option<u64>,
    /// The journal says where its records end; otherwise it is worked out.
    pub recorded: bool,
    pub model: Box<str>,
    pub usage: Usage,
    pub images_left_out: u64,
}

/// What a line is to one request.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The request had it.
    Sent,
    /// Some of it is in the request's instructions.
    Part,
    /// A checkpoint or a later prompt stands for it.
    Replaced,
    /// It never goes to the model.
    Never,
    /// It is what the model answered.
    Reply,
    /// It came after the request.
    Later,
}

impl Mark {
    pub fn word(self) -> &'static str {
        match self {
            Mark::Sent => "sent",
            Mark::Part => "partly sent",
            Mark::Replaced => "replaced",
            Mark::Never => "not sent",
            Mark::Reply => "reply",
            Mark::Later => "later",
        }
    }
}

/// One thing a request had: a part of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub seq: u64,
    pub part: usize,
    /// The request before it, in the conversation, did not have it.
    pub new: bool,
}

/// Something a request could have had, and did not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Absent {
    pub label: String,
    pub detail: String,
    /// Why, in a sentence.
    pub note: String,
    /// The line that says so.
    pub seq: u64,
}

/// What a page of the journal adds.
#[derive(Debug, Default)]
pub struct JournalPage {
    lines: Vec<JournalLine>,
    requests: Vec<ModelRequest>,
    late: Vec<(u64, u32)>,
    skills: Option<(u64, Vec<Box<str>>)>,
    unsure: Option<(u64, String)>,
    hosted: bool,
}

impl JournalPage {
    /// The journal had no more lines.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// The lines read so far and what is known of them.
#[derive(Debug, Default)]
pub struct Journal {
    lines: Vec<JournalLine>,
    requests: Vec<ModelRequest>,
    skills: Option<(u64, Vec<Box<str>>)>,
    unsure: Option<(u64, String)>,
    hosted: bool,
    /// The message line that delivers each input.
    delivered: std::collections::HashMap<Box<str>, u64>,
    revision: u64,
}

impl Journal {
    /// Rises when a page changes what an earlier line is to a request. A
    /// viewer that keeps what it made of the lines makes it again then.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn extend(&mut self, page: JournalPage) {
        let known = self.lines.len();
        let mut revised = known > 0 && page.skills.is_some();
        for line in &page.lines {
            if line.role == Role::Record
                && let Some(input) = &line.input
            {
                self.delivered.insert(input.clone(), line.seq);
                revised |= known > 0;
            }
        }
        self.lines.extend(page.lines);
        self.requests.extend(page.requests);
        for (seq, record) in page.late {
            if let Some(at) = self.at(seq) {
                self.lines[at].records = record..record + 1;
                revised |= at < known;
            }
        }
        self.revision += u64::from(revised);
        self.skills = page.skills.or(self.skills.take());
        self.unsure = self.unsure.take().or(page.unsure);
        self.hosted |= page.hosted;
    }

    pub fn lines(&self) -> &[JournalLine] {
        &self.lines
    }

    pub fn requests(&self) -> &[ModelRequest] {
        &self.requests
    }

    /// The line from which on what the model had is not known, and why.
    pub fn unsure(&self) -> Option<&(u64, String)> {
        self.unsure.as_ref()
    }

    /// Whether another program makes the session's requests, so that the
    /// journal does not say what was in them.
    pub fn hosted(&self) -> bool {
        self.hosted
    }

    pub fn last_seq(&self) -> u64 {
        self.lines.last().map_or(0, |line| line.seq)
    }

    /// The index of line `seq`.
    pub fn at(&self, seq: u64) -> Option<usize> {
        self.lines.binary_search_by_key(&seq, |line| line.seq).ok()
    }

    pub fn line(&self, seq: u64) -> Option<&JournalLine> {
        self.at(seq).map(|at| &self.lines[at])
    }

    /// What `line` is to `request`.
    pub fn mark(&self, line: &JournalLine, request: &ModelRequest) -> Mark {
        if line.seq == request.reply {
            return Mark::Reply;
        }
        if line.seq > request.reply {
            return Mark::Later;
        }
        let record = |at: u32| {
            if at >= request.records.end {
                Mark::Later
            } else if at < request.records.start {
                Mark::Replaced
            } else {
                Mark::Sent
            }
        };
        let latest = |seq: Option<u64>| {
            if seq == Some(line.seq) {
                Mark::Sent
            } else {
                Mark::Replaced
            }
        };
        match line.role {
            _ if !line.records.is_empty() => record(line.records.start),
            Role::Effort(at) => record(at),
            Role::Prompt => latest(request.prompt),
            Role::Checkpoint => latest(request.checkpoint),
            Role::Source => Mark::Part,
            // a notice whose record is still to come
            Role::Record => Mark::Later,
            Role::Own | Role::OtherPrompt | Role::Input | Role::Shell => Mark::Never,
        }
    }

    /// The first request of turn `turn`, or the last before it.
    pub fn first_of_turn(&self, turn: u32) -> Option<usize> {
        let after = self.requests.partition_point(|r| r.turn < turn);
        if self.requests.get(after).is_some_and(|r| r.turn == turn) {
            Some(after)
        } else {
            after.checked_sub(1)
        }
    }

    /// Everything request `at` had, in the order ev builds it: the
    /// instructions, the tools, then the messages.
    pub fn items(&self, at: usize) -> Vec<Item> {
        let Some(request) = self.requests.get(at) else {
            return Vec::new();
        };
        let before = at.checked_sub(1).map(|at| &self.requests[at]);
        let mut items = Vec::new();
        let mut add = |line: &JournalLine, group: Option<Group>| {
            let new = before.is_none_or(|before| !matches!(self.mark(line, before), Mark::Sent));
            for (part, it) in line.parts.iter().enumerate() {
                // reasoning goes back only to the model that made it
                let other =
                    &*it.label == REASONING && line.reasoner.as_deref() != Some(&*request.model);
                if group.is_none_or(|group| it.group == group) && !other {
                    items.push(Item {
                        seq: line.seq,
                        part,
                        new,
                    });
                }
            }
        };
        if let Some(line) = request.prompt.and_then(|seq| self.line(seq)) {
            add(line, Some(Group::Instructions));
            add(line, Some(Group::Tools));
        }
        if let Some(line) = request.checkpoint.and_then(|seq| self.line(seq)) {
            add(line, None);
        }
        let mut messages: Vec<&JournalLine> = self
            .lines
            .iter()
            .take_while(|line| line.seq < request.reply)
            .filter(|line| {
                matches!(line.role, Role::Record | Role::Effort(_))
                    && self.mark(line, request) == Mark::Sent
            })
            .collect();
        // an effort goes after the message it came with
        messages.sort_by_key(|line| match line.role {
            Role::Effort(at) => (at, 1),
            _ => (line.records.start, 0),
        });
        for line in messages {
            add(line, None);
        }
        items
    }

    /// The sent-byte total shown for a selected line or part in Transcript.
    /// The three item sources can overlap, so count each admission rather
    /// than treating it as one boolean. This does not construct a request.
    pub fn display_sent_bytes(&self, at: usize, seq: u64, selected: Option<usize>) -> u64 {
        let (Some(request), Some(line)) = (self.requests.get(at), self.line(seq)) else {
            return 0;
        };
        // After a refused fold the raw display rows can be out of order.
        // Keep the previous list-based count for these uncertain journals.
        if self.unsure.is_some() {
            return self
                .items(at)
                .iter()
                .filter(|item| item.seq == seq && selected.is_none_or(|part| part == item.part))
                .filter_map(|item| line.parts.get(item.part))
                .map(|part| u64::from(part.bytes))
                .sum();
        }
        let prompt = request.prompt == Some(seq);
        let checkpoint = request.checkpoint == Some(seq);
        let message = seq < request.reply
            && matches!(line.role, Role::Record | Role::Effort(_))
            && self.mark(line, request) == Mark::Sent;
        line.parts
            .iter()
            .enumerate()
            .filter_map(|(part, it)| {
                if selected.is_some_and(|selected| selected != part)
                    || (&*it.label == REASONING
                        && line.reasoner.as_deref() != Some(&*request.model))
                {
                    return None;
                }
                let admissions = u64::from(checkpoint)
                    + u64::from(message)
                    + u64::from(prompt && matches!(it.group, Group::Instructions | Group::Tools));
                Some(u64::from(it.bytes) * admissions)
            })
            .sum()
    }

    /// What request `at` could have had and did not.
    pub fn absent(&self, at: usize) -> Vec<Absent> {
        let Some(request) = self.requests.get(at) else {
            return Vec::new();
        };
        let mut absent = Vec::new();
        if request.records.start > 0
            && let Some(seq) = request.checkpoint
        {
            let count = request.records.start;
            absent.push(Absent {
                label: format!("Earlier messages ({count})"),
                detail: "summarized by the checkpoint".into(),
                note: format!(
                    "{count} earlier message{} not sent. The checkpoint summarizes {}.",
                    if count == 1 { " was" } else { "s were" },
                    if count == 1 { "it" } else { "them" },
                ),
                seq,
            });
        }
        let had = || {
            self.lines
                .iter()
                .take_while(|line| line.seq < request.reply)
                .filter(|line| line.role == Role::Record && self.mark(line, request) == Mark::Sent)
        };
        if let Some((seq, skills)) = &self.skills {
            let read: Vec<&str> = had().filter_map(|line| line.skill.as_deref()).collect();
            let unread: Vec<&str> = skills
                .iter()
                .map(|name| &**name)
                .filter(|name| !read.contains(name))
                .collect();
            if !unread.is_empty() && *seq < request.reply {
                let names = unread.join(", ");
                absent.push(Absent {
                    label: format!("Skill files not loaded ({})", unread.len()),
                    detail: format!("only names and descriptions sent: {names}"),
                    note: format!(
                        "Not loaded: {names}. Their names and descriptions are in the system prompt."
                    ),
                    seq: *seq,
                });
            }
        }
        if request.images_left_out > 0 {
            let count = request.images_left_out;
            absent.push(Absent {
                label: format!("Images left out ({count})"),
                detail: "the oldest, over the image limit".into(),
                note: if count == 1 {
                    "The oldest image was left out to fit the image limit.".into()
                } else {
                    format!("The oldest {count} images were left out to fit the image limit.")
                },
                seq: request.reply,
            });
        }
        absent
    }

    /// The message line that delivered input line `line`.
    pub fn delivered(&self, line: &JournalLine) -> Option<u64> {
        if line.role != Role::Input {
            return None;
        }
        self.delivered.get(line.input.as_ref()?).copied()
    }

    /// The few words for what `line` is to request `at`, for a list.
    pub fn status(&self, line: &JournalLine, at: usize) -> Cow<'static, str> {
        let Some(request) = self.requests.get(at) else {
            return Cow::default();
        };
        let mark = self.mark(line, request);
        if mark == Mark::Reply {
            return format!("reply to #{}", at + 1).into();
        }
        if mark == Mark::Never
            && let Some(message) = self.delivered(line).and_then(|seq| self.line(seq))
        {
            return match self.mark(message, request) {
                Mark::Sent => format!("sent as line {}", message.seq).into(),
                other => other.word().into(),
            };
        }
        mark.word().into()
    }

    /// What `line` is to request `at`, in a short sentence or two.
    pub fn place(&self, line: &JournalLine, at: usize) -> String {
        let Some(request) = self.requests.get(at) else {
            return String::new();
        };
        let number = at + 1;
        match (self.mark(line, request), &line.role) {
            (Mark::Reply, _) => format!("The model's reply to request {number}."),
            (Mark::Later, _) => format!("Recorded after request {number} was sent."),
            (Mark::Sent, Role::Prompt) => {
                let tools = line.parts.iter().any(|part| part.group == Group::Tools);
                let what = if tools {
                    "Sent as the system prompt and tool definitions."
                } else {
                    "Sent as the system prompt."
                };
                let first = self
                    .requests
                    .iter()
                    .position(|request| request.prompt == Some(line.seq));
                match first {
                    Some(first) if first < at => {
                        format!("{what} Unchanged since request {}.", first + 1)
                    }
                    _ => what.into(),
                }
            }
            (Mark::Sent, Role::Checkpoint) => format!(
                "Sent first, in place of {} earlier message{}.",
                request.records.start,
                plural(request.records.start as usize)
            ),
            (Mark::Sent, Role::Effort(_)) => "Sent as the reasoning effort.".into(),
            (Mark::Sent, _) => format!(
                "Sent as message {} of {}.",
                line.records.start - request.records.start + 1,
                request.records.len()
            ),
            (Mark::Part, _) => match request.prompt {
                Some(seq) => format!("Partly sent, inside the system prompt at line {seq}."),
                None => "Partly sent, inside the system prompt.".into(),
            },
            (Mark::Replaced, Role::Prompt) => match request.prompt {
                Some(seq) => format!("Not sent. The newer prompt at line {seq} replaced it."),
                None => "Not sent. A newer prompt replaced it.".into(),
            },
            (Mark::Replaced, _) => match request.checkpoint {
                Some(seq) => format!("Not sent. The checkpoint at line {seq} summarizes it."),
                None => "Not sent. A checkpoint summarizes it.".into(),
            },
            (Mark::Never, Role::Input) => match self.delivered(line).and_then(|seq| self.line(seq))
            {
                Some(message) if self.mark(message, request) == Mark::Sent => {
                    format!("Sent as line {}.", message.seq)
                }
                Some(message) => format!("Delivered as line {}.", message.seq),
                None => "Not sent. No turn has delivered it.".into(),
            },
            (Mark::Never, Role::Shell) => "Not sent. The model does not see your commands.".into(),
            (Mark::Never, Role::OtherPrompt) => "Not sent. It is the prompt of a side call.".into(),
            (Mark::Never, _) => "Not sent. ev keeps it for its own records.".into(),
        }
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// Folds the journal's pages in order.
#[derive(Default)]
pub struct JournalReader {
    index: RequestIndex,
    kinds: std::collections::HashMap<Box<str>, Arc<str>>,
    after: u64,
    lost: bool,
}

impl JournalReader {
    /// The last line folded.
    pub fn after(&self) -> u64 {
        self.after
    }

    /// Folds whole lines that follow the ones before.
    pub fn read(&mut self, bytes: &Bytes) -> JournalPage {
        let mut page = JournalPage::default();
        let mut start = 0;
        while let Some(length) = memchr::memchr(b'\n', &bytes[start..]) {
            let line = bytes.slice(start..=start + length);
            start += length + 1;
            self.line(&line, &mut page);
        }
        page
    }

    fn line(&mut self, line: &Bytes, page: &mut JournalPage) {
        let value: Value = serde_json::from_slice(line).unwrap_or_default();
        let seq = value["seq"].as_u64().unwrap_or(self.after + 1);
        self.after = seq;
        let told = tell(&value);
        page.hosted |= matches!(
            value["prompt"]["scope"].as_str(),
            Some("append" | "claude-system")
        );
        let mut entry = JournalLine {
            seq,
            time: value["time"]
                .as_str()
                .and_then(|time| Time::parse_from_rfc3339(time).ok())
                .unwrap_or_default(),
            turn: 0,
            kind: self.kind(&told.kind),
            summary: clip(&told.summary).into(),
            text: line.slice(..line.len() - 1),
            records: 0..0,
            role: told.role,
            parts: told.parts.into(),
            skill: told.skill,
            reasoner: told.reasoner,
            input: told.input,
            words: Box::default(),
        };
        if !self.lost {
            match self.index.apply(line) {
                Ok(indexed) => {
                    entry.turn = indexed.turn;
                    if &*entry.kind == "turn.start" && entry.summary.is_empty() {
                        entry.summary = format!("turn {}", indexed.turn).into();
                    }
                    entry.records = short(indexed.records);
                    if let Some(at) = indexed.effort {
                        entry.role = Role::Effort(narrow(at));
                    }
                    page.late
                        .extend(indexed.late.iter().map(|&(seq, at)| (seq, narrow(at))));
                    if let Some(span) = indexed.request {
                        page.requests.push(request(seq, indexed.turn, span, &value));
                    }
                    if entry.role == Role::Source {
                        let skills = self.index.state().session["skills"]
                            .as_array()
                            .map(|skills| {
                                skills
                                    .iter()
                                    .filter_map(|skill| skill["name"].as_str().map(Into::into))
                                    .collect::<Vec<Box<str>>>()
                            })
                            .filter(|skills| !skills.is_empty());
                        page.skills = skills.map(|skills| (seq, skills)).or(page.skills.take());
                    }
                }
                Err(error) => {
                    self.lost = true;
                    page.unsure = Some((seq, error.message));
                }
            }
        }
        entry.words = format!(
            "{}\n{}\n{}",
            entry.kind,
            entry.summary,
            readable(&value, None)
        )
        .to_lowercase()
        .into();
        page.lines.push(entry);
    }

    fn kind(&mut self, kind: &str) -> Arc<str> {
        if let Some(kept) = self.kinds.get(kind) {
            return Arc::clone(kept);
        }
        let kept: Arc<str> = kind.into();
        self.kinds.insert(kind.into(), Arc::clone(&kept));
        kept
    }
}

fn narrow(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

fn short(range: Range<usize>) -> Range<u32> {
    narrow(range.start)..narrow(range.end)
}

fn request(reply: u64, turn: u32, span: RequestSpan, value: &Value) -> ModelRequest {
    let call = &value["message"]["call"];
    ModelRequest {
        reply,
        turn,
        records: short(span.records),
        prompt: span.prompt,
        checkpoint: span.checkpoint,
        recorded: span.recorded,
        model: str_of(call, "model").into(),
        usage: serde_json::from_value(call["usage"].clone()).unwrap_or_default(),
        images_left_out: call["images_left_out"].as_u64().unwrap_or(0),
    }
}

/// What the words of a line say of it.
struct Told {
    kind: String,
    summary: String,
    role: Role,
    parts: Vec<Part>,
    skill: Option<Box<str>>,
    reasoner: Option<Box<str>>,
    input: Option<Box<str>>,
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn id_of(value: &Value, key: &str) -> Option<Box<str>> {
    value[key]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(Into::into)
}

fn size(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

/// The first words of `text`, on one line.
fn clip(text: &str) -> Box<str> {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > SUMMARY {
            out.truncate(out.floor_char_boundary(SUMMARY));
            out.push('\u{2026}');
            break;
        }
    }
    out.into()
}

fn part(group: Group, label: &str, detail: &str, bytes: usize) -> Part {
    Part {
        group,
        label: label.into(),
        detail: clip(detail),
        bytes: size(bytes),
    }
}

/// What a workspace brought: its instruction files, skills and inputs.
fn workspace(body: &Value) -> String {
    let files = body["instruction_sources"].as_array().map_or(0, Vec::len);
    let skills = body["skills"].as_array().map_or(0, Vec::len);
    let mut words = Vec::new();
    if files > 0 {
        words.push(format!("{files} instruction file{}", plural(files)));
    }
    if skills > 0 {
        words.push(format!("{skills} skill{}", plural(skills)));
    }
    for input in body["inputs"].as_array().into_iter().flatten() {
        words.push(str_of(input, "name").into());
    }
    if words.is_empty() {
        str_of(body, "path").into()
    } else {
        words.join(", ")
    }
}

/// The words for `value`, a whole line.
fn tell(value: &Value) -> Told {
    let kind = str_of(value, "type");
    // a record's payload is under its type, with the dots written out
    let body = &value[kind.replace('.', "_").as_str()];
    let mut told = Told {
        kind: kind.into(),
        summary: String::new(),
        role: Role::Own,
        parts: Vec::new(),
        skill: None,
        reasoner: None,
        input: None,
    };
    match kind {
        "message" => message(body, &mut told),
        "prompt" => prompt(body, &mut told),
        "session" => {
            let settings = &body["settings"];
            told.role = Role::Source;
            told.summary = join(&[
                str_of(body, "cwd"),
                str_of(settings, "model"),
                str_of(settings, "effort"),
                str_of(settings, "permissions"),
            ]);
        }
        "workspace_ready" | "workspace_sources" | "workspace_base" => {
            told.role = Role::Source;
            told.summary = workspace(body);
        }
        "input" => {
            told.role = Role::Input;
            told.summary = str_of(body, "text").into();
            told.input = id_of(body, "id");
        }
        "turn.start" => {
            let notice = str_of(body, "notice");
            if !notice.is_empty() {
                told.role = Role::Record;
                told.parts = vec![part(Group::Messages, "Notice", notice, notice.len())];
            }
            told.summary = notice.into();
        }
        "file.edit" => {
            told.role = Role::Record;
            let path = str_of(&body["edit"], "path");
            told.summary = path.into();
            told.parts = vec![part(Group::Messages, "File edit", path, path.len())];
        }
        "reasoning.effort" => {
            told.summary = str_of(body, "effort").into();
            told.parts = vec![part(
                Group::Messages,
                "Effort",
                &told.summary,
                told.summary.len(),
            )];
        }
        "compact" => {
            told.role = Role::Checkpoint;
            let summary = str_of(body, "summary");
            let bytes = if summary.is_empty() {
                body["replay"]["items"].to_string().len()
            } else {
                summary.len()
            };
            told.summary = if summary.is_empty() {
                "encrypted checkpoint".into()
            } else {
                summary.into()
            };
            told.parts = vec![part(Group::Messages, "Checkpoint", &told.summary, bytes)];
        }
        "turn.end" => {
            let usage = &body["usage"];
            told.summary = join(&[
                str_of(body, "status"),
                &usage["input_tokens"]
                    .as_u64()
                    .map(|n| format!("{} in", grouped(n)))
                    .unwrap_or_default(),
                &usage["output_tokens"]
                    .as_u64()
                    .map(|n| format!("{} out", grouped(n)))
                    .unwrap_or_default(),
            ]);
        }
        _ => told.summary = outline_line(body),
    }
    told
}

fn join(words: &[&str]) -> String {
    let words: Vec<&str> = words.iter().copied().filter(|w| !w.is_empty()).collect();
    words.join(" \u{b7} ")
}

/// `n` with its thousands apart.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn message(body: &Value, told: &mut Told) {
    let (role, text) = (str_of(body, "role"), str_of(body, "text"));
    let what = if body["human_shell"] == true {
        "your shell"
    } else if !str_of(body, "skill").is_empty() {
        "skill"
    } else if body["planning"] == true {
        "planning"
    } else if !str_of(body, "delegation").is_empty() {
        "subagent"
    } else if !str_of(body, "mail").is_empty() {
        "mail"
    } else {
        role
    };
    told.kind = format!("message {what}");
    told.role = if what == "your shell" {
        Role::Shell
    } else {
        Role::Record
    };
    told.input = id_of(body, "input");
    let calls = body["tool_calls"].as_array().map_or(&[][..], Vec::as_slice);
    let mut words = vec![Cow::Borrowed(text)];
    if what == "skill" {
        told.skill = Some(str_of(body, "skill").into());
        words = vec![str_of(body, "skill").into()];
    }
    let label = match what {
        "user" => "You",
        "assistant" => "Reply",
        "tool" => "Tool result",
        "skill" => "Skill",
        "planning" => "Planning",
        "subagent" => "Subagent",
        "mail" => "Mail",
        other => other,
    };
    if let Some((summary, bytes)) = reasoning(body) {
        let words = if summary.is_empty() { SEALED } else { &summary };
        told.parts
            .push(part(Group::Messages, REASONING, words, bytes));
        told.reasoner = Some(str_of(&body["replay"], "model").into());
    }
    if !text.is_empty() || calls.is_empty() {
        told.parts
            .push(part(Group::Messages, label, &words[0], text.len()));
    }
    for image in body["attachments"].as_array().into_iter().flatten() {
        let name = str_of(image, "name");
        let bytes = image["size"].as_u64().unwrap_or(0);
        told.parts.push(part(
            Group::Messages,
            "Image",
            if name.is_empty() {
                str_of(image, "mime")
            } else {
                name
            },
            usize::try_from(bytes).unwrap_or(usize::MAX),
        ));
    }
    for call in calls {
        let arguments = &call["arguments"];
        let whole = arguments.to_string();
        let detail = arguments["command"].as_str().unwrap_or(&whole);
        let said = format!("{} {detail}", str_of(call, "name"));
        told.parts
            .push(part(Group::Messages, "Tool call", &said, whole.len()));
        words.push(said.into());
    }
    words.retain(|words| !words.is_empty());
    // the summary is cut again: no more of a long text need be copied
    let words: Vec<_> = words.iter().map(|words| clip(words)).collect();
    told.summary = words.join("  ");
}

/// The reasoning a reply came with: its summary, and the size of all of it.
/// The provider seals the rest, and gets it back with the next request to
/// the same model.
fn reasoning(body: &Value) -> Option<(String, usize)> {
    let mut found = None;
    for item in body["replay"]["items"].as_array().into_iter().flatten() {
        if item["type"] != "reasoning" {
            continue;
        }
        let (summary, bytes) = found.get_or_insert_with(|| (String::new(), 0));
        for text in item["summary"].as_array().into_iter().flatten() {
            let text = str_of(text, "text");
            if !summary.is_empty() {
                summary.push_str("\n\n");
            }
            summary.push_str(text);
            *bytes += text.len();
        }
        *bytes += str_of(item, "encrypted_content").len();
    }
    found
}

fn prompt(body: &Value, told: &mut Told) {
    let instructions = str_of(body, "instructions");
    let tools = body["tools"].as_array().map_or(&[][..], Vec::as_slice);
    told.role = if str_of(body, "scope") == "system" {
        Role::Prompt
    } else {
        Role::OtherPrompt
    };
    told.parts = vec![part(
        Group::Instructions,
        "System prompt",
        instructions,
        instructions.len(),
    )];
    let mut bytes = 0;
    // in the order of the request, which `readable` counts on
    for tool in tools {
        let field = |key: &str| {
            let flat = str_of(tool, key);
            if flat.is_empty() {
                str_of(&tool["function"], key)
            } else {
                flat
            }
        };
        let size = tool.to_string().len();
        bytes += size;
        let name = field("name");
        let name = if name.is_empty() {
            str_of(tool, "type")
        } else {
            name
        };
        told.parts
            .push(part(Group::Tools, name, field("description"), size));
    }
    told.summary = join(&[
        &format!("instructions {}", bytes_text(instructions.len() as u64)),
        &if tools.is_empty() {
            String::new()
        } else {
            format!("{} tools {}", tools.len(), bytes_text(bytes as u64))
        },
    ]);
}

/// A size in the units the window uses.
pub fn bytes_text(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let n = bytes as f64;
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} kB", n / 1000.0)
    } else {
        format!("{:.1} MB", n / 1_000_000.0)
    }
}

/// The scalars of `value`, on one line.
fn outline_line(value: &Value) -> String {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "id" | "call_id" | "turn"))
            .filter_map(|(_, value)| match value {
                Value::String(text) if !text.is_empty() => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .take(4)
            .collect::<Vec<_>>()
            .join(" \u{b7} "),
        Value::String(text) => text.clone(),
        _ => String::new(),
    }
}

impl JournalLine {
    /// The whole text of the line, or of one part of it, as a reader wants
    /// it: the words of a message, and the fields of any other record.
    pub fn readable(&self, part: Option<usize>) -> String {
        readable(
            &serde_json::from_slice(&self.text).unwrap_or_default(),
            part,
        )
    }

    /// Whether the line has `needle`, which is in lower case.
    pub fn matches(&self, needle: &str) -> bool {
        self.words.contains(needle)
    }

    /// The line as JSON with one value a row. Only space is added, but that
    /// encrypted text is named by its length unless `whole`.
    pub fn json(&self, whole: bool) -> String {
        pretty(std::str::from_utf8(&self.text).unwrap_or_default(), whole)
    }

    /// The line has text only the provider can read.
    pub fn sealed(&self) -> bool {
        memchr::memmem::find(&self.text, b"\"encrypted_content\"").is_some()
    }
}

/// See [`JournalLine::readable`].
fn readable(value: &Value, part: Option<usize>) -> String {
    let kind = str_of(value, "type");
    let body = &value[kind.replace('.', "_").as_str()];
    let mut out = Vec::new();
    match kind {
        "message" => {
            let calls = body["tool_calls"].as_array();
            let text = str_of(body, "text");
            // the same order and count as the line's parts
            if let Some((summary, bytes)) = reasoning(body) {
                out.push(if summary.is_empty() {
                    format!(
                        "[reasoning] {}, sealed: only the provider can read it",
                        bytes_text(bytes as u64)
                    )
                } else {
                    summary
                });
            }
            if !text.is_empty() || calls.is_none_or(Vec::is_empty) {
                out.push(text.to_owned());
            }
            for image in body["attachments"].as_array().into_iter().flatten() {
                out.push(format!("[image] {}", outline(image)));
            }
            for call in calls.into_iter().flatten() {
                out.push(format!(
                    "{}\n{}",
                    str_of(call, "name"),
                    indent(&outline(&call["arguments"]))
                ));
            }
            if let Some(it) = part {
                out = out.into_iter().skip(it).take(1).collect();
            }
        }
        "prompt" => {
            out.push(str_of(body, "instructions").to_owned());
            out.extend(body["tools"].as_array().into_iter().flatten().map(outline));
            // the parts are the instructions, then each tool
            if let Some(it) = part {
                out = out.into_iter().skip(it).take(1).collect();
            }
        }
        "compact" if !str_of(body, "summary").is_empty() => {
            out.push(str_of(body, "summary").to_owned());
        }
        _ => out.push(outline(body)),
    }
    out.retain(|text| !text.is_empty());
    out.join("\n\n")
}

/// `value` as names and values, without JSON's marks. Ciphertext is named
/// by its length.
fn outline(value: &Value) -> String {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| match value {
                Value::String(text) if key == "encrypted_content" => {
                    format!("{key}: {}", sealed(text.len()))
                }
                Value::Object(inner) if inner.is_empty() => format!("{key}: {{}}"),
                Value::Array(inner) if inner.is_empty() => format!("{key}: []"),
                Value::Object(_) | Value::Array(_) => {
                    format!("{key}\n{}", indent(&outline(value)))
                }
                Value::String(text) if text.contains('\n') => {
                    format!("{key}\n{}", indent(text))
                }
                _ => format!("{key}: {}", outline(value)),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Array(values) => values
            .iter()
            .map(|value| format!("- {}", indent(&outline(value)).trim_start()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sealed(bytes: usize) -> String {
    format!("(encrypted, {})", bytes_text(bytes as u64))
}

/// `text`, a JSON value, with one member a row. Its tokens stay as they
/// are, so a number or an escape reads as it is stored.
fn pretty(text: &str, whole: bool) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    let mut at = 0;
    let mut hide = false;
    let row = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let start = at;
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(bytes.len());
                let token = &text[start..at];
                let value = !out.is_empty() && out.ends_with(": ");
                if value && std::mem::take(&mut hide) {
                    out.push_str(&sealed(token.len().saturating_sub(2)));
                } else {
                    hide = !whole && !value && token == "\"encrypted_content\"";
                    out.push_str(token);
                }
                continue;
            }
            open @ (b'{' | b'[') => {
                out.push(char::from(open));
                let next = bytes[at + 1..]
                    .iter()
                    .position(|b| !b.is_ascii_whitespace());
                if let Some(next) = next
                    && matches!(bytes[at + 1 + next], b'}' | b']')
                {
                    out.push(char::from(bytes[at + 1 + next]));
                    at += next + 2;
                    continue;
                }
                depth += 1;
                row(&mut out, depth);
            }
            close @ (b'}' | b']') => {
                depth = depth.saturating_sub(1);
                row(&mut out, depth);
                out.push(char::from(close));
            }
            b',' => {
                out.push(',');
                row(&mut out, depth);
            }
            b':' => out.push_str(": "),
            space if space.is_ascii_whitespace() => {}
            _ => {
                let start = at;
                while at < bytes.len()
                    && !matches!(bytes[at], b',' | b'}' | b']')
                    && !bytes[at].is_ascii_whitespace()
                {
                    at += 1;
                }
                out.push_str(&text[start..at]);
                continue;
            }
        }
        at += 1;
    }
    out
}

#[cfg(test)]
mod tests;
