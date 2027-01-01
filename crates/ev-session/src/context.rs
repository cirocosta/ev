//! Capture requested skill bodies and planning guidance in durable history.
use crate::journal::{AppendClass, decode};
use crate::{
    AtomicBool, BTreeMap, Inner, Ordering, Result, Session, SessionError, Value, json, lock, text,
};
use ev_protocol::authority::{Conversation, DecodedMessages, MessageRecord};
use ev_protocol::{Skill, model::Message};
use serde::Deserialize as _;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

/// One turn's decoded messages and shorter reminders for exact repeats.
/// Indices exclude synthetic checkpoints and summaries.
#[derive(Default)]
pub(crate) struct RequestMessages {
    decoded: DecodedMessages,
    notices: Vec<(usize, Arc<Message>)>,
    pub(crate) blobs: Option<Arc<dyn ev_provider::BlobReader>>,
}

impl RequestMessages {
    pub(crate) fn project(
        session: &Session,
        cache: Option<&mut Self>,
        conversation: Conversation,
        records: &std::ops::Range<usize>,
        repeated: Vec<(Arc<str>, Vec<usize>)>,
    ) -> Vec<Arc<Message>> {
        if cache.is_none() && repeated.is_empty() {
            return conversation.decode();
        }
        let mut fresh = Self::default();
        let Self {
            decoded, notices, ..
        } = cache.unwrap_or(&mut fresh);
        // Never wait on another request's decode. Both paths produce the
        // same original messages before any reminders are substituted.
        let (mut messages, kept, changed) = if !repeated.is_empty()
            && let Ok(mut matches) = session.skill_matches.try_lock()
        {
            matches.decode(conversation, decoded, records.start, &repeated)
        } else {
            let (messages, kept) = conversation.decode_reusing_prefix(decoded);
            (messages, kept, Vec::new())
        };
        let prefix = messages.len() - records.len();
        let retained = &mut messages[prefix..];
        let valid = notices.partition_point(|(index, _)| *index < kept);
        notices.truncate(valid);
        // Compare original bodies before making substitutions. Delivery
        // order across paths may differ from their order in the catalog.
        reuse_skills(retained, kept, repeated, &changed, notices);
        notices[valid..].sort_unstable_by_key(|(index, _)| *index);
        for (index, notice) in notices {
            retained[*index] = notice.clone();
        }
        messages
    }
}

fn reuse_skills(
    messages: &[Arc<Message>],
    kept: usize,
    repeated: Vec<(Arc<str>, Vec<usize>)>,
    changed: &[usize],
    notices: &mut Vec<(usize, Arc<Message>)>,
) {
    for (path, indices) in repeated {
        let next = indices.partition_point(|&index| index < kept);
        if next == indices.len() {
            continue;
        }
        let mut notice = Arc::new(Message {
            role: "user".into(),
            text: format!(
                "The user requested the skill at {} again. Apply its last attached instructions, unchanged.",
                json!(path.as_ref())
            ),
            ..Message::default()
        });
        let mut prior: Option<&Arc<Message>> = None;
        // Start with the last delivery still visible before the new records.
        for &index in &indices[next.saturating_sub(1)..] {
            let current = &messages[index];
            if !current.is_plain_user_text() || current.text.len() <= notice.text.len() {
                prior = None;
            } else if prior.is_some_and(|old| {
                // equal bodies with different metadata and the contended
                // decoder both need a text comparison here.
                Arc::ptr_eq(old, current)
                    || changed.binary_search(&index).is_err() && old.text == current.text
            }) {
                if current.phase != notice.phase
                    || current.reasoning_effort != notice.reasoning_effort
                {
                    let updated = Arc::make_mut(&mut notice);
                    updated.phase.clone_from(&current.phase);
                    updated.reasoning_effort = current.reasoning_effort;
                }
                notices.push((index, notice.clone()));
            } else {
                prior = Some(current);
            }
        }
    }
}

const NORMAL_PLANNING: &str = "Planning mode is off. Earlier planning-mode guidance is historical, including inherited guidance from another session. Follow the user's current request normally within the existing permissions; do not treat a historical plan as authorization to implement it.";

impl Session {
    pub(crate) fn prepare_context(&self, cancel: &AtomicBool) -> Result<()> {
        check_cancel(cancel)?;
        let (turn, catalog, messages, provider) = {
            let mut owner = lock(&self.inner);
            let Some(turn) = owner.state.turn.clone() else {
                return Ok(());
            };
            let Inner {
                journal,
                requests,
                state,
                ..
            } = &mut *owner;
            requests.update(&turn, journal.lines());
            let messages = requests.messages.clone();
            // only an input that may name a skill needs the catalog, which
            // takes longer to decode than the rest of this lock's work.
            let may_name = messages.iter().any(|message| {
                !text(&message.value, "input").is_empty()
                    && text(&message.value, "text").contains('$')
            });
            let catalog = match state.session.get("skills") {
                Some(skills) if may_name => Vec::<Skill>::deserialize(skills)?,
                _ => Vec::new(),
            };
            let provider = text(&state.session["settings"], "provider").to_owned();
            (turn, catalog, messages, provider)
        };
        let native_planning = self.native_planning(&provider);
        let delivered = skill_bodies(&messages);
        let mut bodies = if catalog.is_empty() {
            Vec::new()
        } else {
            let input = messages
                .iter()
                .filter(|message| !text(&message.value, "input").is_empty())
                .map(|message| text(&message.value, "text"))
                .collect::<Vec<_>>()
                .join("\n");
            requested_skills(&catalog, &input, &delivered, cancel)?
        };
        check_cancel(cancel)?;
        let mut owner = lock(&self.inner);
        if owner.stopping || owner.state.turn.as_deref() != Some(&turn) {
            return Err(SessionError::conflict("context preparation interrupted"));
        }
        let start = usize::try_from(owner.state.compact["start"].as_u64().unwrap_or(0))
            .unwrap_or(usize::MAX);
        // compare with the current retained body before any of these
        // appends can change the latest delivery, even for shared paths.
        bodies.retain(|(path, body)| {
            let Some(captured) = delivered.get(path) else {
                return true;
            };
            owner.state.last_skill(path, start).is_none_or(|record| {
                !captured.is_record(record) && text(&record.value(), "text") != body.as_ref()
            })
        });
        for (path, body) in bodies {
            check_cancel(cancel)?;
            self.append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","text":body,"skill":path}),
                AppendClass::Normal,
            )?;
        }
        self.tell_planning(&mut owner, native_planning, start, cancel)
    }

    /// Tell the model that planning is on or off, unless the last message
    /// about it from `start` on already says so.
    fn tell_planning(
        &self,
        owner: &mut Inner,
        native_planning: bool,
        start: usize,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let planning = owner.state.view.planning.as_ref();
        if planning.is_none() && !owner.state.had_planning() {
            return Ok(());
        }
        let body = match planning {
            Some(planning) if planning.enabled => {
                let mut body = planning_context(&planning.path);
                if native_planning {
                    body.push('\n');
                    body.push_str(include_str!("../prompts/plan-implementation-choices.md"));
                }
                body
            }
            _ => NORMAL_PLANNING.into(),
        };
        let latest = owner.state.last_planning(start).map(MessageRecord::value);
        if latest.as_deref().map(|message| text(message, "text")) != Some(body.as_str()) {
            check_cancel(cancel)?;
            self.append(
                owner,
                "message",
                "message",
                json!({"role":"user","text":body,"planning":true}),
                AppendClass::Normal,
            )?;
        }
        Ok(())
    }
}

/// The current turn's input and skill messages in the journal, kept as the
/// journal grows so each model request reads only the records appended since
/// the previous one.
#[derive(Debug, Default)]
pub(crate) struct TurnRequests {
    turn: String,
    scanned: usize,
    started: bool,
    // share captured bodies with preparation after releasing the session lock.
    messages: Vec<Arc<CapturedMessage>>,
}

#[derive(Debug)]
struct CapturedMessage {
    value: Value,
    skill_line: Option<bytes::Bytes>,
}

impl CapturedMessage {
    fn is_record(&self, record: &MessageRecord) -> bool {
        // both handles keep the same immutable bytes alive. a rewritten
        // record drops its line identity and must compare decoded text.
        self.skill_line
            .as_ref()
            .zip(record.line())
            .is_some_and(|(a, b)| a.as_ptr() == b.as_ptr() && a.len() == b.len())
    }
}

impl TurnRequests {
    fn update(&mut self, turn: &str, lines: &[bytes::Bytes]) {
        if self.turn != turn || self.scanned > lines.len() {
            *self = Self {
                turn: turn.into(),
                ..Self::default()
            };
            // the turn starts at its latest turn.start; search back to it.
            if let Some(start) = lines.iter().rposition(|line| starts(&decode(line), turn)) {
                self.started = true;
                for line in &lines[start..] {
                    self.collect(line, decode(line));
                }
            }
            self.scanned = lines.len();
            return;
        }
        for line in &lines[self.scanned..] {
            let event = decode(line);
            if starts(&event, turn) {
                self.started = true;
                self.messages.clear();
            }
            if self.started {
                self.collect(line, event);
            }
        }
        self.scanned = lines.len();
    }
    fn collect(&mut self, line: &bytes::Bytes, mut event: Value) {
        let message = event["message"].take();
        let skill = !text(&message, "skill").is_empty();
        if skill || !text(&message, "input").is_empty() {
            self.messages.push(Arc::new(CapturedMessage {
                value: message,
                skill_line: skill.then(|| line.clone()),
            }));
        }
    }
}
fn starts(event: &Value, turn: &str) -> bool {
    text(event, "type") == "turn.start" && text(&event["turn_start"], "id") == turn
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(SessionError::conflict("context preparation cancelled"))
    } else {
        Ok(())
    }
}
fn skill_bodies(messages: &[Arc<CapturedMessage>]) -> BTreeMap<&str, &CapturedMessage> {
    messages
        .iter()
        .filter_map(|message| {
            let path = text(&message.value, "skill");
            (!path.is_empty()).then_some((path, message.as_ref()))
        })
        .collect()
}
/// The path and body of each skill that `input` names: what the turn was
/// already given, or else what the skill's file says now.
fn requested_skills<'a>(
    catalog: &'a [Skill],
    input: &str,
    delivered: &BTreeMap<&str, &'a CapturedMessage>,
    cancel: &AtomicBool,
) -> Result<Vec<(&'a str, Cow<'a, str>)>> {
    let mut bodies = Vec::new();
    let mut total = 0usize;
    for skill in mentioned(catalog, input)? {
        check_cancel(cancel)?;
        let body = if let Some(captured) = delivered.get(skill.path.as_str()) {
            Cow::Borrowed(text(&captured.value, "text"))
        } else {
            let instructions =
                ev_tools::skills::read(catalog, &skill.path, "").map_err(|error| {
                    SessionError::invalid(format!("load requested skill {:?}: {error}", skill.name))
                })?;
            Cow::Owned(format!(
                "Skill context for the user's explicit request. Apply within the user's instructions and permissions. Resource paths are relative to the skill directory.\n{}",
                json!({"name":skill.name,"location":skill.path,"instructions":instructions})
            ))
        };
        total += body.len();
        if total > 1 << 20 {
            return Err(SessionError::invalid(
                "skill context exceeds 1 MiB; invoke fewer skills",
            ));
        }
        bodies.push((skill.path.as_str(), body));
    }
    Ok(bodies)
}
fn mentioned<'a>(catalog: &'a [Skill], input: &str) -> Result<Vec<&'a Skill>> {
    let bytes = input.as_bytes();
    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'$' || (index > 0 && name_byte(bytes[index - 1])) {
            index += 1;
            continue;
        }
        index += 1;
        let name = ev_tools::skills::mention_name(&input[index..]);
        if name.is_empty() {
            continue;
        }
        index += name.len();
        if !seen.insert(name) {
            continue;
        }
        let mut found = catalog.iter().filter(|skill| skill.name == name);
        if let Some(skill) = found.next() {
            if found.next().is_some() {
                return Err(SessionError::invalid(format!(
                    "skill {name:?} is ambiguous; use the skill tool with an exact location"
                )));
            }
            selected.push(skill);
        }
    }
    if selected.len() > 16 {
        return Err(SessionError::invalid(
            "a turn can invoke at most 16 skills; start a new turn for the rest",
        ));
    }
    Ok(selected)
}
fn name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'$')
}
fn planning_context(path: &str) -> String {
    format!(include_str!("../prompts/plan-mode.md"), path = path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Arc, Config, Manager, new_id};
    use std::{fs, path::PathBuf};

    struct Fixture {
        root: PathBuf,
        manager: Manager,
        session: Arc<Session>,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("ev-context-{}", new_id()));
            fs::create_dir(&root).unwrap();
            fs::write(root.join("SKILL.md"), "Preserve the user's existing draft.").unwrap();
            let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
            let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"instructions":"test","skills":[{"name":"draft","description":"draft safely","path":root.join("SKILL.md")}],"settings":{"provider":"codex","model":"test-model"}}), Vec::new()).unwrap();
            Self {
                root,
                manager,
                session,
            }
        }
        fn record(&self, kind: &str, key: &str, value: Value) {
            let mut owner = lock(&self.session.inner);
            self.session
                .append(&mut owner, kind, key, value, AppendClass::Normal)
                .unwrap();
        }
        fn begin(&self, input: &str) {
            let id = new_id();
            self.record(
                "input",
                "input",
                json!({"id":id,"text":input,"mode":"queue"}),
            );
            self.record("turn.start", "turn_start", json!({"id":new_id()}));
            self.record(
                "message",
                "message",
                json!({"role":"user","text":input,"input":id}),
            );
        }
    }
    #[test]
    fn turn_requests_follow_appends_restarts_and_turn_changes() {
        let line = |record: Value| -> bytes::Bytes { crate::journal::encode(&record).unwrap() };
        let start = |id: &str| line(json!({"type":"turn.start","turn_start":{"id":id}}));
        let input = |text: &str| {
            line(json!({"type":"message","message":{"role":"user","text":text,"input":"i"}}))
        };
        let skill = |path: &str| {
            line(json!({"type":"message","message":{"role":"user","text":"body","skill":path}}))
        };
        let reply = line(json!({"type":"message","message":{"role":"assistant","text":"ok"}}));
        let texts = |requests: &TurnRequests| -> Vec<String> {
            requests
                .messages
                .iter()
                .map(|message| text(&message.value, "text").to_owned())
                .collect()
        };
        let mut records = vec![start("a"), input("first")];
        let mut requests = TurnRequests::default();
        requests.update("b", &records);
        assert!(texts(&requests).is_empty(), "turn b has not started");
        records.extend([input("early"), start("b"), input("second"), reply.clone()]);
        requests.update("b", &records);
        assert_eq!(texts(&requests), ["second"]);
        records.extend([skill("SKILL.md"), reply.clone(), input("steer")]);
        requests.update("b", &records);
        assert_eq!(texts(&requests), ["second", "body", "steer"]);
        // a later start of the same turn begins its requests again, as a search back would.
        records.extend([start("b"), input("again")]);
        requests.update("b", &records);
        assert_eq!(texts(&requests), ["again"]);
        // every record after a turn's latest start belongs to it.
        requests.update("a", &records);
        assert_eq!(
            texts(&requests),
            ["first", "early", "second", "body", "steer", "again"]
        );
        let mut fresh = TurnRequests::default();
        fresh.update("b", &records);
        assert_eq!(texts(&fresh), ["again"]);
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.manager.shutdown();
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    #[cfg(feature = "perf")]
    #[test]
    #[ignore = "manual scoped performance comparison"]
    fn bench_prepare_captured_skill() {
        use crate::perf::{Timer, repeat, report};
        use std::time::Duration;

        for size in [4096, 65536, 1 << 20] {
            let fixture = Fixture::new();
            fixture.begin("Use $draft");
            fixture.record(
                "message",
                "message",
                json!({"role":"user","text":"x".repeat(size),"skill":fixture.root.join("SKILL.md")}),
            );
            let cancel = AtomicBool::new(false);
            let before = lock(&fixture.session.inner).state.last_seq;
            let samples = repeat(3, 30, Duration::from_secs(2), || {
                let timer = Timer::start();
                fixture.session.prepare_context(&cancel).unwrap();
                timer.stop()
            });
            assert_eq!(lock(&fixture.session.inner).state.last_seq, before);
            report(
                "context.prepare",
                "captured skill",
                1,
                size as u64,
                &samples,
            );
        }
    }

    #[test]
    fn captured_skill_survives_compaction_and_source_deletion_without_duplicate_delivery() {
        let fixture = Fixture::new();
        fixture.begin("Use $draft");
        let cancel = AtomicBool::new(false);
        fixture.session.prepare_context(&cancel).unwrap();
        let captured = lock(&fixture.session.inner)
            .state
            .message_records
            .last()
            .unwrap()
            .value()
            .into_owned();
        assert_eq!(
            text(&captured, "skill"),
            fixture.root.join("SKILL.md").to_str().unwrap()
        );
        assert!(text(&captured, "text").contains("Preserve the user's existing draft."));
        fixture.session.prepare_context(&cancel).unwrap();
        {
            let owner = lock(&fixture.session.inner);
            assert_eq!(owner.state.message_records.len(), 2);
            let retained = owner.state.message_records.last().unwrap();
            let delivered = skill_bodies(&owner.requests.messages);
            assert!(delivered[text(&captured, "skill")].is_record(retained));
        }
        fs::remove_file(fixture.root.join("SKILL.md")).unwrap();
        fixture.record(
            "message",
            "message",
            json!({"role":"assistant","text":"research complete"}),
        );
        fixture.record(
            "compact",
            "compact",
            json!({"start":2,"summary":"Earlier research"}),
        );
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(
            lock(&fixture.session.inner)
                .state
                .message_records
                .last()
                .unwrap()
                .value()
                .into_owned(),
            captured
        );
    }

    #[test]
    fn warm_skill_notices_follow_the_unchanged_raw_prefix() {
        let fixture = Fixture::new();
        fixture.begin("Use $draft");
        let session = &fixture.session;
        let settings = lock(&session.inner).state.view.session.settings.clone();
        let tools = session.toolset();
        let mut cache = RequestMessages::default();
        let mut request = || {
            let warm = session.turn_request(&settings, &tools, &mut cache).messages;
            assert_eq!(warm, session.request(&settings, &tools).messages);
            warm
        };
        let original = "original version".repeat(100);
        let changed = "changed version".repeat(100);
        let deliver = |path: &str, body: &str| {
            fixture.record(
                "message",
                "message",
                json!({"role":"user","skill":path,"text":body}),
            );
        };
        for path in ["/b", "/a", "/b", "/a"] {
            deliver(path, &original);
        }
        let first = request();
        assert!(first[3].text.contains("unchanged"));
        assert!(first[4].text.contains("unchanged"));
        deliver("/a", &changed);
        deliver("/b", &original);
        let next = request();
        assert!(Arc::ptr_eq(&first[3], &next[3]));
        assert!(Arc::ptr_eq(&first[4], &next[4]));
        assert_eq!(next[5].text, changed);
        assert!(next[6].text.contains("unchanged"));
        fixture.record(
            "reasoning.effort",
            "reasoning_effort",
            json!({"effort":"high"}),
        );
        let edited = request();
        assert!(edited[0].reasoning_effort.is_some());
        lock(&session.inner).state.message_records[1].make_mut()["text"] = json!(changed);
        let edited = request();
        assert_eq!(edited[3].text, original);
        assert!(edited[6].text.contains("unchanged"));
        fixture.record("compact", "compact", json!({"start":3,"summary":"earlier"}));
        let cut = request();
        assert_eq!(cut[1].text, original);
        assert_eq!(cut[2].text, original);
        assert_eq!(cut[3].text, changed);
        assert!(cut[4].text.contains("unchanged"));
        deliver("/a", &changed);
        deliver("/a", &changed);
        deliver("/a", "short");
        deliver("/a", &changed);
        let appended = request();
        assert!(Arc::ptr_eq(&cut[4], &appended[4]));
        assert!(appended[5].text.contains("unchanged"));
        assert!(Arc::ptr_eq(&appended[5], &appended[6]));
        assert_eq!(appended[7].text, "short");
        assert_eq!(appended[8].text, changed);
    }

    #[test]
    fn first_requests_preserve_versions_when_another_decoder_is_busy() {
        let fixture = Fixture::new();
        fixture.begin("Use $draft");
        let session = &fixture.session;
        let a = "use version A".repeat(128);
        let b = format!("{}B", &a[..a.len() - 1]);
        for text in [&a, &a, &b, &a, &a] {
            fixture.record(
                "message",
                "message",
                json!({"role":"user","skill":"a","text":text}),
            );
        }
        fixture.record(
            "message",
            "message",
            json!({"role":"user","skill":"a","text":a,
            "attachments":[{"ref":"asset","name":"draft.txt"}]}),
        );
        // one path changes its last byte while the other changes only
        // the phase. the reminder must follow the right delivery.
        for (path, text, phase) in [
            ("b", &a, ""),
            ("a", &a, ""),
            ("b", &b, ""),
            ("a", &a, "commentary"),
            ("b", &b, ""),
        ] {
            fixture.record(
                "message",
                "message",
                json!({"role":"user","skill":path,"text":text,"phase":phase}),
            );
        }
        let request = || {
            session
                .request_without_tools(ev_protocol::authority::ReplayTarget::Native {
                    provider: "codex",
                    model: "test-model",
                })
                .0
                .messages
        };
        let original = request();
        for i in [1, 4, 6, 7, 8] {
            assert_eq!(original[i].text, a);
        }
        assert_eq!(original[3].text, b);
        assert_eq!(original[9].text, b);
        assert_eq!(original[6].attachments.len(), 1);
        for i in [2, 5, 10, 11] {
            assert!(original[i].text.contains("unchanged"));
        }
        assert_eq!(original[10].phase, "commentary");
        assert_eq!(request(), original);
        let settings = lock(&session.inner).state.view.session.settings.clone();
        let tools = session.toolset();
        let mut cache = RequestMessages::default();
        for _ in 0..2 {
            let warm = session.turn_request(&settings, &tools, &mut cache);
            assert_eq!(warm.messages, original);
        }
        // Exercise the contended path deterministically. Release the lock
        // before joining even if a regression causes the reader to block.
        std::thread::scope(|scope| {
            let held = lock(&session.skill_matches);
            let (tx, rx) = std::sync::mpsc::channel();
            scope.spawn(move || tx.send(request()).unwrap());
            let result = rx.recv_timeout(std::time::Duration::from_secs(5));
            drop(held);
            assert_eq!(result.unwrap(), original);
        });
    }

    #[test]
    fn skill_references_require_the_exact_version_in_the_selected_history() {
        let fixture = Fixture::new();
        fixture.begin("Use $draft");
        let source = fixture.root.join("SKILL.md");
        let body = "use this version".repeat(100);
        let deliver = |path: &str| {
            fixture.record(
                "message",
                "message",
                json!({"role":"user","text":body,"skill":path}),
            );
        };
        deliver(source.to_str().unwrap());
        deliver("/other/SKILL.md");
        fixture.record("message", "message", json!({"role":"user","text":body}));
        let start = lock(&fixture.session.inner).state.message_records.len();
        deliver(source.to_str().unwrap());
        deliver(source.to_str().unwrap());
        let request = |session: &Arc<Session>, provider: &str| {
            session
                .request_without_tools(ev_protocol::authority::ReplayTarget::Native {
                    provider,
                    model: "test-model",
                })
                .0
                .messages
        };
        let full = request(&fixture.session, "codex");
        assert_eq!(full.len(), 6);
        assert!(full[1..4].iter().all(|m| m.text == body));
        assert!(
            full[4..]
                .iter()
                .all(|m| m.text.contains("unchanged") && m.text.contains(source.to_str().unwrap()))
        );
        let (id, seq) = {
            let owner = lock(&fixture.session.inner);
            (
                text(&owner.state.session, "id").to_owned(),
                owner.state.last_seq,
            )
        };
        let fork = fixture.manager.fork(&id, &new_id(), seq).unwrap();
        assert_eq!(request(&fork, "codex"), full);

        fixture.record("compact", "compact", json!({"start": start, "replay":{
            "provider":"codex","model":"test-model","items":[{"type":"compaction","encrypted_content":"opaque"}]
        }}));
        let retained = request(&fixture.session, "codex");
        assert_eq!(retained.len(), 3);
        assert!(retained[0].replay.is_some());
        assert_eq!(retained[1].text, body);
        assert_eq!(retained[2], full[5]);
        assert_eq!(request(&fixture.session, "other"), full);
        let raw = fixture
            .session
            .request_without_tools(ev_protocol::authority::ReplayTarget::Text)
            .0
            .messages;
        assert_eq!(
            raw, full,
            "same-ID non-native adapter must rebuild skill reminders from the raw boundary"
        );
        fixture.record(
            "compact",
            "compact",
            json!({"start": start+1, "summary": "earlier"}),
        );
        let retained = request(&fixture.session, "codex");
        assert_eq!(retained.len(), 2);
        assert_eq!(retained[1].text, body);
        deliver(source.to_str().unwrap());
        let outgoing = request(&fixture.session, "codex");
        assert_eq!(&outgoing[..2], retained);
        assert_eq!(outgoing[2], full[5]);
        let boundary = lock(&fixture.session.inner).state.last_seq;
        fixture.manager.shutdown().unwrap();
        let reopened = Manager::open(Config::new(fixture.root.join("sessions"))).unwrap();
        assert_eq!(request(&reopened.get(&id).unwrap(), "codex"), outgoing);
        let fork = reopened.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(request(&fork, "codex"), outgoing);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn latest_skill_delivery_keeps_the_same_outbound_messages_after_reload() {
        let fixture = Fixture::new();
        let cancel = AtomicBool::new(false);
        let source = fixture.root.join("SKILL.md");
        fixture.begin("Use $draft");
        fixture.session.prepare_context(&cancel).unwrap();
        fixture.record(
            "message",
            "message",
            json!({"role":"user","text":"latest delivered body","skill":source}),
        );
        let (turn, start, settings) = {
            let owner = lock(&fixture.session.inner);
            (
                owner.state.turn.clone(),
                owner.state.message_records.len(),
                owner.state.view.session.settings.clone(),
            )
        };
        let request =
            |session: &Arc<Session>| session.request(&settings, &session.toolset()).messages;
        let before = request(&fixture.session);
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(request(&fixture.session), before);
        fs::remove_file(source).unwrap();
        fixture.record(
            "compact",
            "compact",
            json!({"start":start,"summary":"earlier research"}),
        );
        fixture.session.prepare_context(&cancel).unwrap();
        let outgoing = request(&fixture.session);
        assert_eq!(
            outgoing
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            [
                "Summary of the earlier conversation:\nearlier research",
                "latest delivered body"
            ],
        );
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(request(&fixture.session), outgoing);
        {
            let mut owner = lock(&fixture.session.inner);
            let mut cold = ev_protocol::authority::AuthoritativeState::default();
            for line in owner.journal.lines() {
                cold.apply_text(std::str::from_utf8(line).unwrap(), line)
                    .unwrap();
            }
            owner.state = cold;
            owner.requests = TurnRequests::default();
        }
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(request(&fixture.session), outgoing);
        fixture.record("turn.end", "turn_end", json!({"id":turn,"status":"done"}));
        let id = text(&fixture.session.info(), "id").to_owned();
        fixture.manager.shutdown().unwrap();
        let reopened = Manager::open(Config::new(fixture.root.join("sessions"))).unwrap();
        assert_eq!(request(&reopened.get(&id).unwrap()), outgoing);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn planning_guidance_is_capability_gated_and_reinjected_after_compaction() {
        for provider in ["codex", "claude"] {
            let fixture = Fixture::new();
            fixture
                .session
                .configure(
                    "human",
                    ev_protocol::Change {
                        provider: provider.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            fixture.record("planning", "planning", json!({"enabled":true}));
            fixture.begin("research");
            let cancel = AtomicBool::new(false);
            fixture.session.prepare_context(&cancel).unwrap();
            let body = text(
                &lock(&fixture.session.inner)
                    .state
                    .message_records
                    .last()
                    .unwrap()
                    .value(),
                "text",
            )
            .to_owned();
            assert_eq!(
                body.contains("call present_plan"),
                provider == "codex",
                "{provider}"
            );
            fixture.record(
                "message",
                "message",
                json!({"role":"assistant","text":"researched"}),
            );
            fixture.record(
                "compact",
                "compact",
                json!({"start":2,"summary":"research"}),
            );
            fixture.session.prepare_context(&cancel).unwrap();
            assert_eq!(
                text(
                    &lock(&fixture.session.inner)
                        .state
                        .message_records
                        .last()
                        .unwrap()
                        .value(),
                    "text"
                ),
                body
            );
        }
    }

    #[test]
    fn steering_loads_a_new_skill_and_planning_off_restores_current_policy() {
        let fixture = Fixture::new();
        fixture.record(
            "planning",
            "planning",
            json!({"enabled":true,"client":"human"}),
        );
        fixture.begin("research");
        let cancel = AtomicBool::new(false);
        fixture.session.prepare_context(&cancel).unwrap();
        let body = lock(&fixture.session.inner)
            .state
            .message_records
            .last()
            .unwrap()
            .value()["text"]
            .as_str()
            .unwrap()
            .to_owned();
        let session_id = text(&lock(&fixture.session.inner).state.session, "id").to_owned();
        assert!(body.contains(&format!(".ev.local/plans/{session_id}.md")));
        assert!(body.contains("never overwrite an existing draft"));
        let id = new_id();
        fixture.record(
            "input",
            "input",
            json!({"id":id,"text":"also use $draft","mode":"steer"}),
        );
        fixture.record(
            "message",
            "message",
            json!({"role":"user","text":"also use $draft","input":id}),
        );
        fixture.session.prepare_context(&cancel).unwrap();
        assert!(
            lock(&fixture.session.inner)
                .state
                .message_records
                .iter()
                .any(|m| !text(&m.value(), "skill").is_empty())
        );
        let turn = lock(&fixture.session.inner).state.turn.clone();
        fixture.record("turn.end", "turn_end", json!({"id":turn,"status":"done"}));
        fixture.record(
            "planning",
            "planning",
            json!({"enabled":false,"client":"human"}),
        );
        fixture.begin("implement the approved request");
        fixture.session.prepare_context(&cancel).unwrap();
        assert_eq!(
            text(
                &lock(&fixture.session.inner)
                    .state
                    .message_records
                    .last()
                    .unwrap()
                    .value(),
                "text"
            ),
            NORMAL_PLANNING
        );
    }
    /// The skill paths that a turn with `input` is given, in a session whose
    /// header has `skills`.
    fn given(skills: Option<Value>, input: &str) -> Vec<String> {
        let mut fixture = Fixture::new();
        let mut header = json!({"id":new_id(),"cwd":fixture.root,"instructions":"test","settings":{"provider":"codex","model":"test-model"}});
        if let Some(skills) = skills {
            header["skills"] = skills;
        }
        fixture.session = fixture.manager.create_raw(header, Vec::new()).unwrap();
        fixture.begin(input);
        fixture
            .session
            .prepare_context(&AtomicBool::new(false))
            .unwrap();
        let owner = lock(&fixture.session.inner);
        let messages = owner.journal.records(0);
        let paths = messages.map(|event| text(&event["message"], "skill").to_owned());
        paths.filter(|path| !path.is_empty()).collect()
    }
    #[test]
    fn only_a_named_skill_of_the_catalog_is_given() {
        let root = std::env::temp_dir().join(format!("ev-context-catalog-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("SKILL.md");
        fs::write(&path, "Preserve the draft.").unwrap();
        let catalog = json!([{"name":"draft","description":"draft safely","path":path}]);
        let path = path.to_str().unwrap();
        for input in ["Use $draft.", "caf\u{e9} \u{2192} $draft \u{2713}"] {
            assert_eq!(given(Some(catalog.clone()), input), [path], "{input}");
            assert!(given(Some(json!([])), input).is_empty(), "{input}");
            assert!(given(None, input).is_empty(), "{input}");
        }
        for input in ["It costs $5, or $ 7.", "draft", "na\u{ef}ve"] {
            assert!(given(Some(catalog.clone()), input).is_empty(), "{input}");
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn selection_rejects_ambiguity_and_ignores_embedded_or_unknown_names() {
        let first = Skill {
            name: "draft".into(),
            path: "/a/SKILL.md".into(),
            description: String::new(),
        };
        assert_eq!(
            mentioned(
                std::slice::from_ref(&first),
                "word$draft $$draft $unknown $draft $draft"
            )
            .unwrap()
            .len(),
            1
        );
        let mut duplicate = first.clone();
        duplicate.path = "/b/SKILL.md".into();
        assert!(mentioned(&[first, duplicate], "$draft").is_err());
    }
    #[test]
    fn cancelled_context_does_not_publish_guidance() {
        let fixture = Fixture::new();
        fixture.begin("$draft");
        assert!(
            fixture
                .session
                .prepare_context(&AtomicBool::new(true))
                .is_err()
        );
        assert_eq!(lock(&fixture.session.inner).state.message_records.len(), 1);
    }

    #[test]
    fn forked_planning_history_does_not_authorize_new_work() {
        let fixture = Fixture::new();
        fixture.record(
            "planning",
            "planning",
            json!({"enabled":true,"client":"human"}),
        );
        fixture.begin("research the change");
        fixture
            .session
            .prepare_context(&AtomicBool::new(false))
            .unwrap();
        let (source, boundary) = {
            let owner = lock(&fixture.session.inner);
            (
                text(&owner.state.session, "id").to_owned(),
                owner.state.last_seq,
            )
        };
        let fork = fixture.manager.fork(&source, &new_id(), boundary).unwrap();
        let mut owner = lock(&fork.inner);
        let id = new_id();
        fork.append(
            &mut owner,
            "input",
            "input",
            json!({"id":id,"text":"continue","mode":"queue"}),
            AppendClass::Normal,
        )
        .unwrap();
        fork.append(
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":new_id()}),
            AppendClass::Normal,
        )
        .unwrap();
        fork.append(
            &mut owner,
            "message",
            "message",
            json!({"role":"user","text":"continue","input":id}),
            AppendClass::Normal,
        )
        .unwrap();
        drop(owner);
        fork.prepare_context(&AtomicBool::new(false)).unwrap();
        let owner = lock(&fork.inner);
        assert_eq!(
            text(&owner.state.message_records.last().unwrap().value(), "text"),
            NORMAL_PLANNING
        );
    }
}
