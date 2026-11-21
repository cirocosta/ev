//! Narrow owner-side durable guest projection, with no routing authority.
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::{collections::BTreeMap, io};

const MAX_ROWS: usize = 128;
const MAX_TEXT: usize = 32 * 1024;
const MAX_FRAME: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Scope,
    Source,
    Limit,
}

#[derive(Debug)]
pub(crate) struct Approval {
    // Trusted owner configuration only. Never deserialize from a guest.
    session: String,
    generation: String,
    human: BTreeMap<String, String>,
    assistant: BTreeMap<u64, String>,
}

impl Approval {
    pub(crate) fn new(
        session: String,
        generation: String,
        human: BTreeMap<String, String>,
        assistant: BTreeMap<u64, String>,
    ) -> Result<Self, Error> {
        if !valid_id(&session)
            || !valid_id(&generation)
            || !human.keys().all(|s| valid_id(s))
            || assistant.contains_key(&0)
        {
            return Err(Error::Scope);
        }
        if human.len().saturating_add(assistant.len()) > MAX_ROWS
            || human
                .values()
                .chain(assistant.values())
                .any(|s| !shareable_text(s))
        {
            return Err(Error::Limit);
        }
        Ok(Self {
            session,
            generation,
            human,
            assistant,
        })
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }
}

fn valid_id(s: &str) -> bool {
    s.len() <= 96
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn shareable_text(s: &str) -> bool {
    s.len() <= MAX_TEXT && !s.trim().is_empty()
}

#[derive(Serialize)]
struct Snapshot<'a> {
    v: u8,
    r#type: &'static str,
    generation: &'a str,
    cursor: Ordinal,
    rows: &'a [Row<'a>],
    before: Option<()>,
}

#[derive(Serialize)]
struct Row<'a> {
    id: String,
    order: Ordinal,
    rev: Ordinal,
    turn: String,
    kind: &'static str,
    role: &'static str,
    text: &'a str,
}

struct Ordinal(usize);
impl Serialize for Ordinal {
    fn serialize<S: Serializer>(&self, encoder: S) -> Result<S::Ok, S::Error> {
        encoder.collect_str(&self.0)
    }
}

#[derive(Default)]
struct BoundedFrame(Vec<u8>);
impl io::Write for BoundedFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Turn {
    source: String,
    shell: bool,
    approved_segment: bool,
    guest: Option<usize>,
}

/// Advances from the raw owner cut; private source positions never enter DTOs.
/// One immutable approval manifest defines one generation. Only append is
/// supported; any rewrite or permission change invalidates that generation.
pub(crate) struct Projector<'a> {
    approval: &'a Approval,
    seen: BTreeMap<&'a str, bool>,
    at: u64,
    turn: Option<Turn>,
    turns: usize,
    rows: Vec<Row<'a>>,
    closed: bool,
}

impl<'a> Projector<'a> {
    pub(crate) fn new(approval: &'a Approval) -> Self {
        Self {
            approval,
            seen: BTreeMap::new(),
            at: 0,
            turn: None,
            turns: 0,
            rows: Vec::new(),
            closed: false,
        }
    }

    pub(crate) fn cut(&self) -> u64 {
        self.at
    }

    pub(crate) fn line(&mut self, line: &[u8]) -> Result<(), Error> {
        // A line is an EV-owned, size-admitted journal record, not network input.
        let event: Value = serde_json::from_slice(line).map_err(|_| Error::Source)?;
        self.event(&event)
    }

    pub(crate) fn event(&mut self, e: &Value) -> Result<(), Error> {
        let seq = e.get("seq").and_then(Value::as_u64).ok_or(Error::Source)?;
        if self.at.checked_add(1) != Some(seq) {
            return Err(Error::Source);
        }
        let kind = e.get("type").and_then(Value::as_str).ok_or(Error::Source)?;
        if seq == 1 && kind != "session" {
            return Err(Error::Scope);
        }
        match kind {
            "session" => {
                let session = &e["session"];
                if seq != 1
                    || session["id"].as_str() != Some(self.approval.session())
                    || !session["parent"].is_null()
                    || !session["companion"].is_null()
                {
                    return Err(Error::Scope);
                }
            }
            "input" => {
                let input = &e["input"];
                if let Some((id, approved)) = input["id"]
                    .as_str()
                    .and_then(|id| self.approval.human.get_key_value(id))
                {
                    let accepted = empty(&input["from"])
                        && off(&input["compact"])
                        && input["implementation"].is_null()
                        && input["voice"].is_null()
                        && input["review"].is_null()
                        && input["resume"].is_null()
                        && input["text"].as_str() == Some(approved);
                    self.seen
                        .entry(id.as_str())
                        .and_modify(|ok| *ok = false)
                        .or_insert(accepted);
                }
            }
            "discard" => {
                if let Some(id) = e["discard"]["input"].as_str()
                    && let Some(ok) = self.seen.get_mut(id)
                {
                    *ok = false;
                }
            }
            "turn.start" if !self.closed => {
                let turn = &e["turn_start"];
                let source = turn["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Source)?;
                self.turn = Some(Turn {
                    source: source.into(),
                    shell: !off(&turn["human_shell"]),
                    approved_segment: false,
                    guest: None,
                });
            }
            "turn.end" if !self.closed => {
                if self
                    .turn
                    .as_ref()
                    .is_some_and(|t| e["turn_end"]["id"].as_str() == Some(t.source.as_str()))
                {
                    self.turn = None;
                } else if self.turn.is_some() {
                    return Err(Error::Source);
                }
            }
            "close" => {
                self.closed = true;
                self.turn = None;
            }
            "message" if !self.closed => self.message(seq, &e["message"])?,
            _ => {}
        }
        self.at = seq;
        Ok(())
    }

    fn message(&mut self, seq: u64, m: &Value) -> Result<(), Error> {
        let Some(turn) = self.turn.as_mut().filter(|t| !t.shell) else {
            return Ok(());
        };
        let (role, text) = match m["role"].as_str() {
            Some("user") => {
                let approved = m["input"]
                    .as_str()
                    .and_then(|id| {
                        let accepted = self.seen.get_mut(id)?;
                        if !std::mem::take(accepted) {
                            return None;
                        }
                        self.approval.human.get(id)
                    })
                    .filter(|s| {
                        m["text"].as_str() == Some(s)
                            && ["from", "mail", "delegation", "skill"]
                                .into_iter()
                                .all(|k| empty(&m[k]))
                            && ["voice", "human_shell", "planning"]
                                .into_iter()
                                .all(|k| off(&m[k]))
                            && m["memory"].is_null()
                    });
                turn.approved_segment = approved.is_some();
                let Some(text) = approved else { return Ok(()) };
                ("human", text)
            }
            Some("assistant")
                if turn.approved_segment && off(&m["interrupted"]) && off(&m["human_shell"]) =>
            {
                let Some(text) = self
                    .approval
                    .assistant
                    .get(&seq)
                    .filter(|text| m["text"].as_str() == Some(text))
                else {
                    return Ok(());
                };
                ("assistant", text)
            }
            _ => return Ok(()),
        };
        if self.rows.len() == MAX_ROWS {
            return Err(Error::Limit);
        }
        let guest = *turn.guest.get_or_insert_with(|| {
            self.turns += 1;
            self.turns
        });
        let order = self.rows.len() + 1;
        self.rows.push(Row {
            id: format!("m_{order}"),
            order: Ordinal(order),
            rev: Ordinal(1),
            turn: format!("t_{guest}"),
            kind: "message",
            role,
            text,
        });
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, Error> {
        if self.at == 0 {
            return Err(Error::Scope);
        }
        let mut frame = BoundedFrame::default();
        serde_json::to_writer(
            &mut frame,
            &Snapshot {
                v: 1,
                r#type: "snapshot",
                generation: &self.approval.generation,
                cursor: Ordinal(self.rows.len()),
                rows: &self.rows,
                before: None,
            },
        )
        .map_err(|_| Error::Limit)?;
        Ok(frame.0)
    }
}

fn empty(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}
fn off(v: &Value) -> bool {
    v.is_null() || v.as_bool() == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(id: &str, text: &str) -> Value {
        json!({"id":id, "text":text, "mode":"steer"})
    }

    fn fixture() -> Vec<Value> {
        let records = [
            json!({"type":"session", "session":{"id":"owner_session", "cwd":"/private-path"}}),
            json!({"type":"input", "input":input("direct", "Share 🎯")}),
            json!({"type":"turn.start", "turn_start":{"id":"private_turn"}}),
            json!({"type":"prompt", "prompt":{"text":"private instructions"}}),
            json!({"type":"message", "message":{"role":"user","text":"Share 🎯","input":"direct","attachments":[{"ref":"private_ref"}]}}),
            json!({"type":"message", "message":{"role":"tool","text":"private result"}}),
            json!({"type":"message", "message":{"role":"assistant","text":"Approved reply","marks":[{"path":"/private-ref"}]}}),
            json!({"type":"message", "message":{"role":"assistant","text":"private unapproved answer"}}),
            json!({"type":"input", "input":{"id":"indirect","text":"same words","from":"notification"}}),
            json!({"type":"message", "message":{"role":"user","text":"same words","input":"indirect","from":"notification"}}),
            json!({"type":"message", "message":{"role":"assistant","text":"Do not expose"}}),
            json!({"type":"turn.end", "turn_end":{"id":"private_turn"}}),
        ];
        records
            .into_iter()
            .enumerate()
            .map(|(i, mut e)| {
                e["seq"] = json!(i + 1);
                e
            })
            .collect()
    }

    fn approval() -> Approval {
        Approval::new(
            "owner_session".into(),
            "generation-a".into(),
            [
                ("direct".into(), "Share 🎯".into()),
                ("indirect".into(), "same words".into()),
            ]
            .into(),
            [(7, "Approved reply".into()), (11, "Do not expose".into())].into(),
        )
        .unwrap()
    }

    #[test]
    fn state_is_cut_independent_and_guest_ids_do_not_expose_source_coordinates() {
        let approval = approval();
        let records = fixture();
        let mut p = Projector::new(&approval);
        for e in &records[..6] {
            p.event(e).unwrap()
        }
        assert_eq!(p.cut(), 6);
        let before: Value = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
        assert_eq!(before["cursor"], "1");
        for e in &records[6..] {
            p.event(e).unwrap()
        }
        let bytes = p.snapshot().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        for secret in [
            "private",
            "indirect",
            "owner_session",
            "same words",
            "Do not expose",
        ] {
            assert!(!text.contains(secret), "{secret}");
        }
        let after: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(after["cursor"], "2");
        assert_eq!(after["rows"][0], before["rows"][0]);
        assert_eq!(
            after["rows"][1],
            json!({
                "id":"m_2","order":"2","rev":"1","turn":"t_1","kind":"message","role":"assistant","text":"Approved reply"
            })
        );
        let mut whole = Projector::new(&approval);
        for e in &records {
            whole.line(&serde_json::to_vec(e).unwrap()).unwrap()
        }
        assert_eq!(bytes, whole.snapshot().unwrap());
    }

    #[test]
    fn protection_checks_raw_delivery_metadata_content_and_session() {
        let approval = approval();
        for key in [
            "from",
            "mail",
            "delegation",
            "skill",
            "memory",
            "voice",
            "planning",
            "human_shell",
            "text",
        ] {
            let mut records = fixture();
            records[4]["message"][key] = json!("unapproved");
            let mut p = Projector::new(&approval);
            for e in &records {
                p.event(e).unwrap()
            }
            let snapshot: Value = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
            assert_eq!(snapshot["rows"], json!([]), "{key}");
        }
        for relation in ["parent", "companion", "id"] {
            let mut records = fixture();
            records[0]["session"][relation] = json!("not authorized");
            assert_eq!(
                Projector::new(&approval).event(&records[0]),
                Err(Error::Scope)
            );
        }
        let mut records = fixture();
        records[6]["message"]["text"] = json!("unrelated reply at same sequence");
        let mut p = Projector::new(&approval);
        for e in &records {
            p.event(e).unwrap()
        }
        let snapshot: Value = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
        assert_eq!(snapshot["cursor"], "1");
    }

    #[test]
    fn gaps_fail_and_escaped_bytes_are_bounded_before_delivery() {
        let approval = approval();
        let records = fixture();
        let mut p = Projector::new(&approval);
        p.event(&records[0]).unwrap();
        assert_eq!(p.event(&records[2]), Err(Error::Source));
        assert_eq!(p.cut(), 1);
        let text = "\0".repeat(MAX_TEXT);
        let approval = Approval::new(
            "owner_session".into(),
            "generation-a".into(),
            [("direct".into(), text.clone())].into(),
            [(6, text.clone())].into(),
        )
        .unwrap();
        let mut p = Projector::new(&approval);
        for e in [
            json!({"seq":1,"type":"session","session":{"id":"owner_session"}}),
            json!({"seq":2,"type":"input","input":input("direct",&text)}),
            json!({"seq":3,"type":"turn.start","turn_start":{"id":"owner-turn"}}),
            json!({"seq":4,"type":"message","message":{"role":"user","input":"direct","text":text}}),
            json!({"seq":5,"type":"noop"}),
            json!({"seq":6,"type":"message","message":{"role":"assistant","text":text}}),
        ] {
            p.event(&e).unwrap();
        }
        assert!(matches!(p.snapshot(), Err(Error::Limit)));
    }
}
