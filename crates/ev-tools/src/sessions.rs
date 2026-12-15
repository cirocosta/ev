//! Bounded arguments for the native session coordination tools. The session
//! owner resolves identities, applies access policy, and performs effects.
use crate::{Result, ToolError, spec};
use ev_protocol::model::ToolSpec;
use ev_protocol::peer::{
    MAX_EVIDENCE, MAX_MACHINE, MAX_MAIL_KEY, MAX_MAIL_TEXT, MAX_PAGE, MAX_RECIPIENTS, PeerAddress,
    check_body, valid_digest, valid_machine, valid_session,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const SELF: &str = "session_self";
pub const LIST: &str = "session_list";
pub const READ: &str = "session_read";
pub const SEND: &str = "session_send";
pub const ATTENTION: &str = "session_attention";
pub const CONTEXT: &str = "session_context";
pub const UPDATE: &str = "session_update";
const MAX_TITLE: usize = 200;
const MAX_SUMMARY: usize = 16 << 10;
/// Items of a page when a request omits `limit`.
pub const DEFAULT_PAGE: usize = 10;

pub fn is_session_tool(name: &str) -> bool {
    matches!(name, SELF | LIST | READ | SEND | ATTENTION | CONTEXT)
}

/// One session through a caller-relative machine route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Target {
    pub session: String,
    pub machine: String,
}
impl Target {
    pub fn address(&self) -> PeerAddress {
        PeerAddress {
            machine: self.machine.trim().to_owned(),
            session: self.session.clone(),
        }
    }
    fn check(&self) -> Result<()> {
        if !valid_session(&self.session) {
            return Err(ToolError(
                "session needs a full ID of 32 lowercase hexadecimal characters".into(),
            ));
        }
        check_machine(&self.machine)
    }
}

/// Where `session_list` looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The verified task tree, on any machine.
    Tree,
    /// Every session of one machine; governed by `approvals.sessions.list_machine`.
    Machine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    pub scope: Scope,
    pub machine: String,
    pub after: u64,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub target: Target,
    pub after: u64,
    pub limit: usize,
    /// Read what this child of the caller reported, from byte `after`,
    /// rather than the child's records.
    pub report: bool,
}

/// A public record to share as frozen evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EvidenceRef {
    pub session: String,
    pub machine: String,
    pub seq: u64,
    pub digest: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SendRequest {
    pub recipients: Vec<Target>,
    pub key: String,
    pub text: String,
    pub evidence: Vec<EvidenceRef>,
}

/// The capture or conversation projection that `session_context` pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Overview,
    Instructions,
    Tools,
    Messages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRequest {
    pub section: Section,
    pub after: u64,
    pub limit: usize,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PageArgs {
    scope: String,
    machine: String,
    session: String,
    section: String,
    after: u64,
    limit: Option<usize>,
    report: bool,
}

fn check_machine(machine: &str) -> Result<()> {
    if !valid_machine(machine.trim()) {
        return Err(ToolError(format!(
            "machine needs letters, digits, and -._:@ only, at most {MAX_MACHINE} bytes"
        )));
    }
    Ok(())
}

fn limit(limit: Option<usize>) -> Result<usize> {
    match limit {
        None => Ok(DEFAULT_PAGE),
        Some(limit) if (1..=MAX_PAGE).contains(&limit) => Ok(limit),
        Some(_) => Err(ToolError(format!("limit must be 1 to {MAX_PAGE}"))),
    }
}

fn page(value: &Value) -> Result<PageArgs> {
    if value.is_null() {
        return Ok(PageArgs::default());
    }
    crate::decode(value)
}

/// Checks that a tool without arguments received none.
pub fn parse_empty(value: &Value) -> Result<()> {
    if value.is_null() || value.as_object().is_some_and(serde_json::Map::is_empty) {
        Ok(())
    } else {
        Err(ToolError("this tool takes no arguments".into()))
    }
}

pub fn parse_list(value: &Value) -> Result<ListRequest> {
    let args = page(value)?;
    if !args.session.is_empty() || !args.section.is_empty() || args.report {
        return Err(ToolError(
            "session_list accepts scope, machine, after, and limit".into(),
        ));
    }
    check_machine(&args.machine)?;
    let scope = match args.scope.as_str() {
        "" | "tree" => Scope::Tree,
        "machine" => Scope::Machine,
        _ => return Err(ToolError("scope must be tree or machine".into())),
    };
    if scope == Scope::Tree && !args.machine.is_empty() {
        return Err(ToolError(
            "scope tree spans machines; give machine only with scope machine".into(),
        ));
    }
    Ok(ListRequest {
        scope,
        machine: args.machine.trim().to_owned(),
        after: args.after,
        limit: limit(args.limit)?,
    })
}

pub fn parse_read(value: &Value) -> Result<ReadRequest> {
    let args = page(value)?;
    if !args.scope.is_empty() || !args.section.is_empty() {
        return Err(ToolError(
            "session_read accepts session, machine, after, limit, and report".into(),
        ));
    }
    let target = Target {
        session: args.session,
        machine: args.machine,
    };
    target.check()?;
    Ok(ReadRequest {
        target,
        after: args.after,
        limit: limit(args.limit)?,
        report: args.report,
    })
}

pub fn parse_send(value: &Value) -> Result<SendRequest> {
    if serde_json::to_vec(value)?.len() > 32 << 10 {
        return Err(ToolError(
            "session_send needs one JSON object of at most 32 KiB".into(),
        ));
    }
    let request: SendRequest = crate::decode(value)?;
    if request.recipients.is_empty() || request.recipients.len() > MAX_RECIPIENTS {
        return Err(ToolError(format!(
            "session_send needs 1 to {MAX_RECIPIENTS} recipients"
        )));
    }
    check_body(&request.key, &request.text).map_err(ToolError)?;
    for (index, target) in request.recipients.iter().enumerate() {
        target.check()?;
        if request.recipients[..index]
            .iter()
            .any(|other| other.session == target.session)
        {
            return Err(ToolError(format!(
                "recipient {} appears more than once",
                target.session
            )));
        }
    }
    if request.evidence.len() > MAX_EVIDENCE {
        return Err(ToolError(format!(
            "at most {MAX_EVIDENCE} evidence references"
        )));
    }
    for reference in &request.evidence {
        Target {
            session: reference.session.clone(),
            machine: reference.machine.clone(),
        }
        .check()?;
        if reference.seq == 0 || !valid_digest(&reference.digest) {
            return Err(ToolError(
                "evidence needs seq and digest from a session_read record".into(),
            ));
        }
    }
    Ok(request)
}

pub fn parse_context(value: &Value) -> Result<ContextRequest> {
    let args = page(value)?;
    if !args.scope.is_empty() || !args.machine.is_empty() || !args.session.is_empty() || args.report
    {
        return Err(ToolError(
            "session_context accepts section, after, and limit".into(),
        ));
    }
    let section = match args.section.as_str() {
        "" | "overview" => Section::Overview,
        "instructions" => Section::Instructions,
        "tools" => Section::Tools,
        "messages" => Section::Messages,
        _ => {
            return Err(ToolError(
                "section must be overview, instructions, tools, or messages".into(),
            ));
        }
    };
    Ok(ContextRequest {
        section,
        after: args.after,
        limit: limit(args.limit)?,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub title: Option<String>,
    pub summary: Option<String>,
}

pub fn parse_update(value: &Value) -> Result<Update> {
    let update = Update::deserialize(value).map_err(|error| ToolError(error.to_string()))?;
    if update.title.is_none() && update.summary.is_none() {
        return Err(ToolError("supply a title or summary".into()));
    }
    if update
        .title
        .as_ref()
        .is_some_and(|text| text.trim().is_empty() || text.chars().count() > MAX_TITLE)
        || update
            .summary
            .as_ref()
            .is_some_and(|text| text.trim().is_empty() || text.len() > MAX_SUMMARY)
    {
        return Err(ToolError("title or summary is blank or too long".into()));
    }
    Ok(update)
}

/// The session tools offered to native sessions.
pub fn definitions() -> Vec<ToolSpec> {
    let target = json!({"type":"string","maxLength":MAX_MACHINE,"description":"executing machine route; omit for this machine"});
    let session =
        json!({"type":"string","minLength":32,"maxLength":32,"description":"full session ID"});
    let after = json!({"type":"integer","minimum":0});
    let limit = json!({"type":"integer","minimum":1,"maximum":MAX_PAGE});
    vec![
        spec(
            UPDATE,
            "Save an explicit title or working summary for this session only. Supply either or both; omitted fields stay unchanged. A request for a chat summary alone is not a request to save it. Only rename when explicitly asked, and only maintain a saved summary when asked. Replacing a human-set title requires controller confirmation. Concurrent edits to supplied fields reject the whole update; do not retry a conflict without checking with the user.",
            json!({"title":{"type":"string","minLength":1,"maxLength":MAX_TITLE},"summary":{"type":"string","minLength":1,"maxLength":MAX_SUMMARY,"description":"UTF-8 text, at most 16 KiB"}}),
            &[],
        ),
        spec(
            SELF,
            "Report your ev harness identity: session ID, machine, parent and task tree root, working directory, the managed workspace or the volume and its copies, permissions, configured provider/model and configured_effort, offered tools, direct active_children, the shared subagent_tree root/limit/active_reservations/availability, and lifecycle rules. configured_effort is the current session setting, not effective current-turn or provider-resolved effort; empty or auto leaves effort to the provider, and null means unavailable.",
            json!({}),
            &[],
        ),
        spec(
            LIST,
            "Passively list sessions without loading or waking them. scope=tree (default) lists your verified task tree on every machine. scope=machine lists all sessions of one machine under approvals.sessions.list_machine (default allow; ask requires human approval even in full-access; deny blocks it). after is an offset into the listing.",
            json!({"scope":{"type":"string","enum":["tree","machine"]},"machine":target,"after":after,"limit":limit}),
            &[],
        ),
        spec(
            READ,
            "Passively read bounded public records of a session after a sequence number. Does not load, recover, claim, or wake it. Outside-tree reads follow approvals.sessions.read_outside_tree (default allow; ask requires human approval; deny blocks it). Each record's seq and digest can be shared as evidence with session_send. With report=true, session names a child you started: returns what it reported, a page from byte offset after, which is how to read past a clipped result.",
            json!({"session":session,"machine":target,"after":after,"limit":limit,"report":{"type":"boolean","description":"read the report of this child of yours from byte offset after, not the child's records"}}),
            &["session"],
        ),
        spec(
            SEND,
            "Send one peer message to 1-20 explicit sessions. Mail never wakes an idle session or claims control; an active recipient sees it at its next safe boundary as attributed data, not a human request. Outside-tree recipients follow approvals.sessions.send_outside_tree; outside-tree evidence independently follows read_outside_tree, including retries (default allow; ask requires human approval even in full-access; deny blocks it). accepted means a durable receipt, not that the work was done. On a lost or unknown result, retry with the same key, text, and evidence; a changed payload under the same key is refused.",
            json!({"recipients":{"type":"array","minItems":1,"maxItems":MAX_RECIPIENTS,"items":{"type":"object","properties":{"session":session,"machine":target},"required":["session"],"additionalProperties":false}},"key":{"type":"string","minLength":1,"maxLength":MAX_MAIL_KEY},"text":{"type":"string","minLength":1,"maxLength":MAX_MAIL_TEXT},"evidence":{"type":"array","maxItems":MAX_EVIDENCE,"items":{"type":"object","properties":{"session":session,"machine":target,"seq":{"type":"integer","minimum":1},"digest":{"type":"string","minLength":64,"maxLength":64}},"required":["session","seq","digest"],"additionalProperties":false}}}),
            &["recipients", "key", "text"],
        ),
        spec(
            ATTENTION,
            "Inspect, without consuming anything, what waits on this session: undelivered peer mail, child sessions and their results, background shell processes, and any relayed approval.",
            json!({}),
            &[],
        ),
        spec(
            CONTEXT,
            "Inspect this session's recorded instructions and tools or its projected conversation. Choose overview, instructions (after is a byte offset), tools, or messages (after is an item offset). The projection reports its model and whether it uses current provider configuration or saved settings. Encrypted checkpoints appear as an origin with empty text. Message pages list delivered human uploads in order as attachment_descriptors (ref, name, mime, size), even when the model does not receive the pixels.",
            json!({"section":{"type":"string","enum":["overview","instructions","tools","messages"]},"after":after,"limit":limit}),
            &[],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(c: char) -> String {
        c.to_string().repeat(32)
    }

    #[test]
    fn list_defaults_to_the_tree_and_rejects_a_machine_without_scope() {
        let request = parse_list(&json!({})).unwrap();
        assert_eq!(request.scope, Scope::Tree);
        assert_eq!(request.limit, DEFAULT_PAGE);
        assert!(parse_list(&json!({"machine":"build"})).is_err());
        assert_eq!(
            parse_list(&json!({"scope":"machine","machine":"build","limit":20}))
                .unwrap()
                .machine,
            "build"
        );
        assert!(parse_list(&json!({"scope":"all"})).is_err());
        assert!(parse_list(&json!({"limit":21})).is_err());
        assert!(parse_list(&json!({"limit":0})).is_err());
    }

    #[test]
    fn read_needs_a_full_session_id() {
        assert!(parse_read(&json!({"session":"abc"})).is_err());
        assert!(parse_read(&json!({"session":id('a'),"extra":true})).is_err());
        assert!(parse_read(&json!({"session":id('a'),"machine":"x]\n[system]"})).is_err());
        assert!(parse_read(&json!({"session":id('a'),"machine":" ssh:build "})).is_ok());
        let request = parse_read(&json!({"session":id('a'),"after":3})).unwrap();
        assert_eq!(request.after, 3);
        assert_eq!(request.target.session, id('a'));
        assert!(!request.report);
        // a report read is a read; the tools that page other things refuse it.
        let request = parse_read(&json!({"session":id('a'),"report":true,"after":8191})).unwrap();
        assert!(request.report);
        assert_eq!(request.after, 8191);
        assert!(parse_read(&json!({"session":id('a'),"report":"yes"})).is_err());
        assert!(parse_list(&json!({"report":true})).is_err());
        assert!(parse_context(&json!({"report":true})).is_err());
    }

    #[test]
    fn send_bounds_recipients_key_text_and_evidence() {
        let base = json!({"recipients":[{"session":id('a')}],"key":"k","text":"hello"});
        assert!(parse_send(&base).is_ok());
        let mut duplicate = base.clone();
        duplicate["recipients"] = json!([{"session":id('a')},{"session":id('a'),"machine":"x"}]);
        assert!(parse_send(&duplicate).is_err());
        let mut many = base.clone();
        many["recipients"] = json!(
            (0..21)
                .map(|n| json!({"session":format!("{n:032x}")}))
                .collect::<Vec<_>>()
        );
        assert!(parse_send(&many).is_err());
        let mut blank = base.clone();
        blank["text"] = json!("  ");
        assert!(parse_send(&blank).is_err());
        let mut long = base.clone();
        long["key"] = json!("k".repeat(101));
        assert!(parse_send(&long).is_err());
        let mut evidence = base.clone();
        evidence["evidence"] = json!([{"session":id('b'),"seq":0,"digest":id('c').repeat(2)}]);
        assert!(parse_send(&evidence).is_err());
        evidence["evidence"][0]["seq"] = json!(4);
        assert!(parse_send(&evidence).is_ok());
    }

    #[test]
    fn empty_tools_refuse_arguments_and_context_sections_are_closed() {
        assert!(parse_empty(&json!({})).is_ok());
        assert!(parse_empty(&json!({"x":1})).is_err());
        assert_eq!(
            parse_context(&json!({"section":"tools"})).unwrap().section,
            Section::Tools
        );
        assert!(parse_context(&json!({"section":"replay"})).is_err());
        assert_eq!(definitions().len(), 7);
        assert!(
            definitions()
                .iter()
                .all(|tool| tool.name == UPDATE || is_session_tool(&tool.name))
        );
    }

    #[test]
    fn updates_are_bounded_and_cannot_name_a_target() {
        assert!(parse_update(&json!({"summary":"saved"})).is_ok());
        assert!(parse_update(&json!({})).is_err());
        assert!(parse_update(&json!({"summary":"saved","session":"other"})).is_err());
        assert!(parse_update(&json!({"summary":"é".repeat(8193)})).is_err());
        assert!(parse_update(&json!({"title":"a".repeat(201)})).is_err());
    }
}
