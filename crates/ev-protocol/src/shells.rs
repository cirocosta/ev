use std::borrow::Cow;
use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::{ToolCall, ToolResult};

pub type ShellLocation = (usize, usize);

/// Incremental, derived shell observations; original transcript evidence is untouched.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Shells {
    processes: FxHashMap<ShellLocation, ShellProcess>,
    locations: FxHashMap<ShellLocation, ShellLocation>,
    waits: FxHashMap<ShellLocation, WaitReport>,
    ids: FxHashMap<String, ShellLocation>,
    observed_backgrounds: BTreeSet<ShellLocation>,
    revision: u64,
    last_changed_entry: Option<usize>,
}

#[derive(Default, Clone, Debug, PartialEq)]
struct WaitReport {
    origins: Vec<ShellLocation>,
    unmatched_failure: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellProcess {
    pub origin: ShellLocation,
    pub id: String,
    pub observations: Vec<ShellObservation>,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellObservation {
    pub at: ShellLocation,
    pub seq: u64,
    pub output: Option<ShellOutput>,
    pub running: Option<bool>,
    pub exit_code: Option<i64>,
    /// The shell flagged failure-like text despite reporting exit zero.
    pub output_warning: bool,
    pub truncated: bool,
}

// identity validation skips output without allocating it; only a result
// that fails the full parse below needs it.
#[derive(Deserialize)]
struct Identity<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
}

// one pass reads the identity and the observation, so the output is
// scanned once. required literal output prevents incomplete JSON objects
// from looking like observations. the output is kept as its JSON string,
// unescaped only once a terminal reads it.
#[derive(Deserialize)]
struct Parsed<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    output: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    warning: Option<&'a serde_json::value::RawValue>,
    running: Option<bool>,
    exit_code: Option<i64>,
    #[serde(default)]
    truncated: bool,
}

struct Observation {
    output: ShellOutput,
    output_warning: bool,
    running: Option<bool>,
    exit_code: Option<i64>,
    truncated: bool,
}

impl ToolCall {
    /// The workspace accepts a JSON string for the array too. The journal
    /// keeps the original arguments, so readers must handle both forms.
    pub fn shell_wait_ids(&self) -> Option<Cow<'_, [Value]>> {
        match &self.arguments["ids"] {
            Value::Array(ids) => Some(Cow::Borrowed(ids)),
            Value::String(text) => serde_json::from_str(text).ok().map(Cow::Owned),
            _ => None,
        }
    }
}

impl Shells {
    pub fn process(&self, at: ShellLocation) -> Option<&ShellProcess> {
        self.processes.get(self.locations.get(&at)?)
    }

    /// The original calls updated by this report. A wait can report on
    /// several processes while keeping a separate aggregate tool row.
    pub fn origins(&self, at: ShellLocation) -> &[ShellLocation] {
        if let Some(origin) = self.locations.get(&at) {
            std::slice::from_ref(origin)
        } else {
            self.waits.get(&at).map_or(&[], |report| &report.origins)
        }
    }

    /// The first nonzero exit with no originating command in this chapter.
    /// All other exits belong to the matching process row.
    pub fn wait_failure(&self, at: ShellLocation) -> Option<i64> {
        self.waits.get(&at)?.unmatched_failure
    }

    /// A reader that only needs process metadata can drop the output just
    /// indexed. This is local to the reader and leaves revisions unchanged.
    pub fn release_output(&mut self, at: ShellLocation, seq: u64) {
        for origin in self.locations.get(&at).into_iter().chain(
            self.waits
                .get(&at)
                .into_iter()
                .flat_map(|report| &report.origins),
        ) {
            if let Some(process) = self.processes.get_mut(origin)
                && let Some(last) = process.observations.last_mut()
                && last.at == at
                && last.seq == seq
            {
                last.output = None;
            }
        }
    }

    /// Processes observed running at least once, including those later completed.
    pub fn observed_backgrounds(&self) -> impl Iterator<Item = &ShellProcess> {
        self.observed_backgrounds
            .iter()
            .filter_map(|at| self.processes.get(at))
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn last_changed_entry(&self) -> Option<usize> {
        self.last_changed_entry
    }

    fn changed(&mut self, origin: ShellLocation) {
        self.revision += 1;
        self.last_changed_entry = Some(origin.0);
        if let Some(process) = self.processes.get_mut(&origin) {
            process.revision = self.revision;
        }
    }

    pub(crate) fn register(&mut self, at: ShellLocation, call: &ToolCall) {
        if call.name == "shell" && matches!(argument(call, "action"), "poll" | "stop") {
            if let Some(origin) = self.ids.get(argument(call, "id")).copied() {
                self.locations.insert(at, origin);
                self.changed(origin);
            }
            return;
        }
        let command = call.arguments.get("command").and_then(|v| v.as_str());
        let run = call.name == "experiment"
            || (call.name == "shell" && matches!(argument(call, "action"), "" | "run"));
        if !run || command.is_none_or(str::is_empty) {
            return;
        }
        self.processes.insert(
            at,
            ShellProcess {
                origin: at,
                id: String::new(),
                observations: Vec::new(),
                revision: 0,
            },
        );
        self.locations.insert(at, at);
        self.changed(at);
    }

    pub(crate) fn result(
        &mut self,
        at: ShellLocation,
        seq: u64,
        call: &ToolCall,
        result: &ToolResult,
    ) {
        if call.name == "shell" && argument(call, "action") == "wait" {
            self.wait_result(at, seq, call, result);
            return;
        }
        let origin = if self.processes.contains_key(&at) {
            at
        } else {
            if call.name != "shell" || !matches!(argument(call, "action"), "poll" | "stop") {
                return;
            }
            let Some(origin) = self.ids.get(argument(call, "id")).copied() else {
                return;
            };
            origin
        };
        let observation = decode(at, seq, result, |id| {
            (origin == at || argument(call, "id") == id)
                && self.ids.get(id).is_none_or(|existing| *existing == origin)
        });
        let Some((id, observation)) = observation else {
            // rejected observations leave the original tool result visible as an ordinary row.
            if origin == at {
                self.processes.remove(&at);
                self.observed_backgrounds.remove(&at);
            }
            if self.locations.remove(&at).is_some() {
                self.changed(origin);
            }
            return;
        };
        let process = self.processes.get_mut(&origin).unwrap();
        if process.id != id {
            process.id = id.to_string();
        }
        if observation.running == Some(true) {
            self.observed_backgrounds.insert(origin);
        }
        process.observations.push(observation);
        if !self.ids.contains_key(id.as_ref()) {
            self.ids.insert(id.into_owned(), origin);
        }
        self.locations.insert(at, origin);
        self.changed(origin);
    }

    fn wait_result(&mut self, at: ShellLocation, seq: u64, call: &ToolCall, result: &ToolResult) {
        #[derive(Deserialize)]
        struct WaitRows<'a> {
            #[serde(borrow)]
            results: Vec<Parsed<'a>>,
        }
        if result.failed || result.skipped || result.interrupted {
            return;
        }
        let Some(ids) = call.shell_wait_ids() else {
            return;
        };
        let Ok(reply) = serde_json::from_str::<WaitRows<'_>>(&result.text) else {
            return;
        };
        if ids.len() != reply.results.len()
            || !(1..=4).contains(&ids.len())
            || !ids
                .iter()
                .zip(&reply.results)
                .all(|(id, row)| id.as_str() == Some(row.id.as_ref()))
        {
            return;
        }
        let mut report = WaitReport::default();
        for row in reply.results {
            let Some(output) = row.output.and_then(|raw| ShellOutput::from_json(raw.get())) else {
                continue;
            };
            let Some(&origin) = self.ids.get(row.id.as_ref()) else {
                if row.running == Some(false)
                    && let Some(code) = row.exit_code.filter(|&code| code != 0)
                {
                    report.unmatched_failure.get_or_insert(code);
                }
                continue;
            };
            if report.origins.contains(&origin) {
                continue;
            }
            if row.running == Some(true) {
                self.observed_backgrounds.insert(origin);
            }
            self.processes
                .get_mut(&origin)
                .expect("indexed shell")
                .observations
                .push(ShellObservation {
                    at,
                    seq,
                    running: row.running,
                    exit_code: row.exit_code,
                    output_warning: output_warning(row.running, row.exit_code, row.warning),
                    truncated: row.truncated,
                    output: Some(output),
                });
            report.origins.push(origin);
            self.changed(origin);
        }
        // Keep the wait itself as a normal tool row, not a single-process alias.
        if !report.origins.is_empty() {
            self.last_changed_entry = report.origins.iter().map(|origin| origin.0).min();
        }
        if !report.origins.is_empty() || report.unmatched_failure.is_some() {
            self.waits.insert(at, report);
        }
    }
}

fn argument<'a>(call: &'a ToolCall, key: &str) -> &'a str {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
}

// Only the presence of a nonempty advisory matters during replay.
fn output_warning(
    running: Option<bool>,
    exit: Option<i64>,
    warning: Option<&serde_json::value::RawValue>,
) -> bool {
    running == Some(false)
        && exit == Some(0)
        && warning.is_some_and(|raw| matches!(raw.get().as_bytes(), [b'"', _, .., b'"']))
}

fn decode_text(text: &str) -> (Option<Cow<'_, str>>, Option<Observation>) {
    // Plain command output cannot decode as either struct. Serde accepts
    // both JSON objects and positional arrays for structs.
    if !text.trim_ascii_start().starts_with(['{', '[']) {
        return (None, None);
    }
    // an observation that fails the full parse may still carry a valid identity.
    let parsed = serde_json::from_str::<Parsed<'_>>(text)
        .ok()
        .and_then(|parsed| {
            let output = match parsed.output {
                Some(raw) => Some(ShellOutput::from_json(raw.get())?),
                None => None,
            };
            Some((parsed, output))
        });
    match parsed {
        Some((
            Parsed {
                id,
                warning,
                running,
                exit_code,
                truncated,
                ..
            },
            output,
        )) => (
            Some(id),
            output.map(|output| Observation {
                output,
                output_warning: output_warning(running, exit_code, warning),
                running,
                exit_code,
                truncated,
            }),
        ),
        None => (
            serde_json::from_str::<Identity<'_>>(text)
                .ok()
                .map(|identity| identity.id),
            None,
        ),
    }
}

fn decode(
    at: ShellLocation,
    seq: u64,
    result: &ToolResult,
    accepts: impl FnOnce(&str) -> bool,
) -> Option<(Cow<'_, str>, ShellObservation)> {
    if result.skipped {
        return None;
    }
    let (identity, json) = decode_text(&result.text);
    let facts = result.facts.as_ref().and_then(|f| f.shell.as_ref());
    if let (Some(f), Some(j)) = (facts, identity.as_ref())
        && f.id != *j
    {
        return None;
    }
    let id = match facts {
        Some(f) => Cow::Borrowed(f.id.as_str()),
        None => identity?,
    };
    if id.is_empty() || !accepts(&id) {
        return None;
    }
    if json.is_none() && facts.is_none() {
        return None;
    }
    // facts remain authoritative even when the persisted JSON was capped.
    // background defaults to false in old or partial facts; only an exit code
    // makes that false value evidence of completion.
    let running = facts
        .and_then(|f| {
            if f.background {
                Some(true)
            } else {
                f.exit_code.map(|_| false)
            }
        })
        .or_else(|| json.as_ref().and_then(|j| j.running));
    // old or partial facts with neither field say nothing of the exit.
    let exit_code = match facts {
        Some(f) if f.background || f.exit_code.is_some() => f.exit_code,
        _ => json.as_ref().and_then(|j| j.exit_code),
    };
    let truncated = facts.is_some_and(|f| f.truncated) || json.as_ref().is_none_or(|j| j.truncated);
    Some((
        id,
        ShellObservation {
            at,
            seq,
            running,
            exit_code,
            output_warning: running == Some(false)
                && exit_code == Some(0)
                && json.as_ref().is_some_and(|j| j.output_warning),
            truncated,
            output: json.map(|j| j.output),
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use serde::Deserialize;

    use super::{ShellObservation, Shells, decode};
    use crate::{Facts, ShellFacts, ToolCall, ToolResult};

    // the two-pass decoding that the single pass replaced, kept to show
    // both accept and refuse the same results with the same observation.
    fn two_pass(result: &ToolResult, accepted: &str) -> Option<(String, ShellObservation)> {
        #[derive(Deserialize)]
        struct Identity<'a> {
            #[serde(borrow)]
            id: Cow<'a, str>,
        }
        #[derive(Deserialize)]
        struct Observation {
            output: String,
            warning: Option<serde_json::Value>,
            running: Option<bool>,
            exit_code: Option<i64>,
            #[serde(default)]
            truncated: bool,
        }
        if result.skipped {
            return None;
        }
        let identity = serde_json::from_str::<Identity<'_>>(&result.text).ok();
        let facts = result.facts.as_ref().and_then(|f| f.shell.as_ref());
        if let (Some(f), Some(j)) = (facts, identity.as_ref())
            && f.id != j.id
        {
            return None;
        }
        let complete_identity = identity.is_some();
        let id = match facts {
            Some(f) => Cow::Borrowed(f.id.as_str()),
            None => identity?.id,
        };
        if id.is_empty() || id != accepted {
            return None;
        }
        let json = complete_identity
            .then(|| serde_json::from_str::<Observation>(&result.text).ok())
            .flatten();
        if json.is_none() && facts.is_none() {
            return None;
        }
        let running = facts
            .and_then(|f| {
                if f.background {
                    Some(true)
                } else {
                    f.exit_code.map(|_| false)
                }
            })
            .or_else(|| json.as_ref().and_then(|j| j.running));
        let exit_code =
            facts.map_or_else(|| json.as_ref().and_then(|j| j.exit_code), |f| f.exit_code);
        let truncated =
            facts.is_some_and(|f| f.truncated) || json.as_ref().is_none_or(|j| j.truncated);
        Some((
            id.into_owned(),
            ShellObservation {
                at: (0, 0),
                seq: 1,
                running,
                exit_code,
                output_warning: running == Some(false)
                    && exit_code == Some(0)
                    && json.as_ref().is_some_and(|j| {
                        j.running == Some(false)
                            && j.exit_code == Some(0)
                            && j.warning
                                .as_ref()
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                    }),
                truncated,
                output: json.map(|j| j.output.into()),
            },
        ))
    }

    fn result(text: &str, facts: Option<ShellFacts>, skipped: bool) -> ToolResult {
        ToolResult {
            seq: 0,
            attachments: None,
            time: crate::Time::default(),
            text: text.into(),
            failed: false,
            interrupted: false,
            skipped,
            facts: facts.map(|shell| {
                Box::new(Facts {
                    shell: Some(shell),
                    ..Facts::default()
                })
            }),
            run: None,
        }
    }

    #[test]
    fn only_the_latest_matching_observation_loses_its_output() {
        let mut shells = Shells::default();
        let run = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"command":"cargo test"}),
            ..Default::default()
        };
        let poll = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"action":"poll","id":"sh1"}),
            ..Default::default()
        };
        let first = result(
            r#"{"id":"sh1","running":true,"output":"start"}"#,
            None,
            false,
        );
        let last = result(r#"{"id":"sh1","exit_code":7,"output":"end"}"#, None, false);
        shells.register((1, 0), &run);
        shells.result((1, 0), 4, &run, &first);
        shells.register((1, 1), &poll);
        shells.result((1, 1), 6, &poll, &last);
        let mut expected = shells.clone();
        shells.release_output((1, 0), 4);
        shells.release_output((1, 0), 6);
        shells.release_output((1, 1), 4);
        assert_eq!(shells, expected);
        shells.release_output((1, 1), 6);
        expected.processes.get_mut(&(1, 0)).unwrap().observations[1].output = None;
        assert_eq!(shells, expected);
    }

    #[test]
    fn an_observation_can_be_a_positional_array() {
        let r = result(" \n[\"sh1\",\"ok\",null,false,0,false]", None, false);
        let (id, observation) = decode((1, 0), 2, &r, |_| true).expect("shell result");
        assert_eq!(id, "sh1");
        assert_eq!(observation.output.unwrap().text(), "ok");
        assert_eq!(observation.exit_code, Some(0));
    }

    #[test]
    fn single_pass_matches_two_pass_decoding() {
        let texts = [
            r#"{"id":"sh1","running":false,"exit_code":0,"output":"a\nb"}"#,
            r#"{"id":"sh1","running":false,"exit_code":0,"output":"a","warning":"check"}"#,
            r#"{"id":"sh1","running":false,"exit_code":0,"output":"a","warning":""}"#,
            r#"{"id":"sh1","running":false,"exit_code":0,"output":"a","warning":{}}"#,
            r#"{"id":"sh1","running":true,"exit_code":0,"output":"a","warning":"check"}"#,
            r#"{"id":"sh1","running":false,"exit_code":1,"output":"a","warning":"check"}"#,
            r#"{"exit_code":0,"id":"sh1","output":"x","running":true,"truncated":true}"#,
            r#"{"id":"sh1","output":null,"exit_code":1}"#,
            r#"{"id":"sh1","exit_code":1}"#,
            r#"{"id":"sh1","running":"yes","output":"x"}"#,
            r#"{"id":"sh1","exit_code":"0","output":"x"}"#,
            r#"{"id":"sh1","truncated":1,"output":"x"}"#,
            r#"{"id":"sh1","output":"x","output":"y"}"#,
            r#"{"id":"sh1","id":"sh2","output":"x"}"#,
            r#"{"id":"sh\"1","output":"esc \"q\""}"#,
            r#"{"id":"sh1","output":"x","extra":{"nested":[1,2]}}"#,
            r#"{"id":"","output":"x"}"#,
            r#"{"id":7,"output":"x"}"#,
            r#"{"output":"x"}"#,
            r#"{"id":"sh1","output":"x"} trailing"#,
            r#"{"id":"sh2","output":"x"}"#,
            r#"["sh1"]"#,
            " \r\n\t[\"sh1\"]",
            "\t\n { \"id\": \"sh1\", \"output\": \"ok\" }",
            "  {\"id\":\"sh2\",",
            "plain text output",
            "  compiled 42 targets",
            "\n  \t",
            "42",
            r#""sh1""#,
            "",
        ];
        let facts = [
            None,
            Some(ShellFacts {
                id: "sh1".into(),
                exit_code: Some(0),
                ..ShellFacts::default()
            }),
            Some(ShellFacts {
                id: "sh1".into(),
                exit_code: Some(1),
                ..ShellFacts::default()
            }),
            Some(ShellFacts {
                id: "sh1".into(),
                background: true,
                truncated: true,
                ..ShellFacts::default()
            }),
            Some(ShellFacts {
                id: "sh2".into(),
                ..ShellFacts::default()
            }),
        ];
        for text in texts {
            for fact in &facts {
                for skipped in [false, true] {
                    for accepted in ["sh1", "sh2", "sh\"1"] {
                        let r = result(text, fact.clone(), skipped);
                        let single = decode((0, 0), 1, &r, |id| id == accepted)
                            .map(|(id, o)| (id.into_owned(), o));
                        assert_eq!(
                            single,
                            two_pass(&r, accepted),
                            "{text} {fact:?} {skipped} {accepted}"
                        );
                    }
                }
            }
        }
    }
}

/// A shell observation's output, kept as the JSON string it was read
/// from and unescaped when first read: a long replay folds many outputs
/// that no terminal shows.
#[derive(Clone)]
pub struct ShellOutput {
    /// The JSON string, quotes and all, or empty once `text` holds it.
    json: Box<str>,
    text: std::sync::OnceLock<String>,
}

impl ShellOutput {
    /// The output `json` holds, a value `serde_json` has read, when it
    /// is a string a full parse accepts.
    fn from_json(json: &str) -> Option<Self> {
        if !json.starts_with('"') {
            return None;
        }
        // a code point escape may be a lone surrogate, which only a full
        // parse rejects; such strings are rare enough to read now.
        if json.contains("\\u") {
            return serde_json::from_str::<String>(json).ok().map(Self::from);
        }
        Some(Self {
            json: json.into(),
            text: std::sync::OnceLock::new(),
        })
    }

    fn borrowed_text(&self) -> Option<&str> {
        if let Some(text) = self.text.get() {
            return Some(text);
        }
        let inner = &self.json[1..self.json.len() - 1];
        (!inner.contains('\\')).then_some(inner)
    }

    pub fn text(&self) -> &str {
        self.borrowed_text().unwrap_or_else(|| {
            self.text
                .get_or_init(|| serde_json::from_str(&self.json).unwrap_or_default())
        })
    }

    /// Read output without retaining a decoded copy of its journal text.
    pub fn uncached_text(&self) -> Cow<'_, str> {
        self.borrowed_text().map_or_else(
            || Cow::Owned(serde_json::from_str(&self.json).unwrap_or_default()),
            Cow::Borrowed,
        )
    }

    /// Read output without caching, skipping JSON decode when possible.
    pub fn text_if_contains(&self, needle: &str) -> Option<Cow<'_, str>> {
        // Ordinary JSON escapes cannot produce an ASCII letter other than
        // via a Unicode escape, and from_json already decodes those.
        if self.text.get().is_none()
            && needle.bytes().all(|b| b.is_ascii_alphabetic())
            && !self.json.contains(needle)
        {
            return None;
        }
        let text = self.uncached_text();
        text.contains(needle).then_some(text)
    }

    pub fn is_empty(&self) -> bool {
        self.text
            .get()
            .map_or(self.json.as_ref() == "\"\"", String::is_empty)
    }
}

impl From<String> for ShellOutput {
    fn from(text: String) -> Self {
        Self {
            json: Box::default(),
            text: std::sync::OnceLock::from(text),
        }
    }
}

impl From<&str> for ShellOutput {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

impl std::ops::Deref for ShellOutput {
    type Target = str;

    fn deref(&self) -> &str {
        self.text()
    }
}

impl PartialEq for ShellOutput {
    fn eq(&self, other: &Self) -> bool {
        self.text() == other.text()
    }
}

impl std::fmt::Debug for ShellOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.text().fmt(f)
    }
}

#[cfg(test)]
mod output_tests {
    use super::ShellOutput;

    #[test]
    fn scanning_shell_output_does_not_fill_the_decode_cache() {
        for (json, expected) in [
            (r#""quiet\nprogress""#, None),
            (
                r#""quiet\nwarning: unused""#,
                Some("quiet\nwarning: unused"),
            ),
        ] {
            let output = ShellOutput::from_json(json).unwrap();
            assert_eq!(output.text_if_contains("warning").as_deref(), expected);
            assert!(!output.is_empty());
            assert!(output.text.get().is_none());
            assert_eq!(
                output.uncached_text(),
                serde_json::from_str::<String>(json).unwrap()
            );
            assert!(output.text.get().is_none());
        }
        let escaped = ShellOutput::from_json(r#""\u0077arning: unused""#).unwrap();
        assert_eq!(
            escaped.text_if_contains("warning").as_deref(),
            Some("warning: unused")
        );
    }

    /// Outputs read as `serde_json` reads them, and those it rejects are
    /// rejected.
    #[test]
    fn outputs_read_as_serde_json_reads_them() {
        let cases = [
            r#""plain""#,
            r#""""#,
            r#""a\nb\tc\r\"q\" \\ \/ \b\f""#,
            r#""\u00e9 \u4e2d \ud83d\ude00 end""#,
            r#""\u0000""#,
            "\"caf\u{e9} \u{1f600}\"",
            r#""\ud83d""#,
            r#""\ud83d\u0041""#,
            r#""\ude00""#,
            "12",
            "null",
        ];
        for json in cases {
            let expected = serde_json::from_str::<String>(json).ok();
            let output = ShellOutput::from_json(json);
            assert_eq!(output.as_deref(), expected.as_deref(), "{json}");
        }
    }
}
