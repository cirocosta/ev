//! Validated builtin reads for deferred execution.

use crate::{Result, ToolError, ToolResult, ToolSet, cap, codemode, files, read_arguments, search};
use ev_protocol::model::ToolCall;
use files::coordination::Seen;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// An owned builtin capability; construction does not access files.
/// Private variants prevent callers from substituting arbitrary tool names.
pub struct PreparedRead {
    directory: PathBuf,
    observations: std::sync::Arc<std::sync::Mutex<files::coordination::Observations>>,
    read: Read,
}

enum Read {
    File(files::ReadArgs),
    Glob(search::GlobArgs),
    Grep(search::GrepArgs),
    Skill(ev_protocol::Skill, String),
    Mcp(std::sync::Arc<dyn crate::ToolExtension>, ToolCall),
}

impl ToolSet {
    pub fn can_defer_read(&self, name: &str) -> bool {
        (ev_protocol::deferred_local_read(name) && (name != "skill" || !self.skills.is_empty()))
            || self.deferred_mcp(name).is_some()
    }

    fn deferred_mcp(&self, name: &str) -> Option<&std::sync::Arc<dyn crate::ToolExtension>> {
        if !ev_protocol::deferred_read_name(name) {
            return None;
        }
        self.extensions
            .iter()
            .find(|extension| extension.independent_builtin_read(name))
    }

    pub fn prepare_read(&self, call: &ToolCall) -> Result<PreparedRead> {
        self.prepare_read_inner(call, false)
    }

    /// Prepare a compiler-generated read with ordinary call diagnostics.
    pub fn prepare_read_for_call(&self, call: &ToolCall) -> Result<PreparedRead> {
        self.prepare_read_inner(call, true)
    }

    fn prepare_read_inner(&self, call: &ToolCall, from_call: bool) -> Result<PreparedRead> {
        if !call.arguments.is_object() {
            return Err(ToolError(
                "deferred read arguments must be an object".into(),
            ));
        }
        let read = match call.name.as_str() {
            "read_file" => {
                let args: files::ReadArgs = read_arguments(&call.arguments)?;
                args.validate()?;
                Read::File(args)
            }
            "glob_files" => {
                let args: search::GlobArgs = read_arguments(&call.arguments)?;
                args.validate_recipe()?;
                Read::Glob(args)
            }
            "grep_files" => {
                let args: search::GrepArgs = read_arguments(&call.arguments)?;
                args.validate_recipe()?;
                Read::Grep(args)
            }
            "skill" if !from_call && !self.skills.is_empty() => {
                let args: crate::SkillArgs = read_arguments(&call.arguments)?;
                let skill = self
                    .skills
                    .iter()
                    .find(|skill| skill.path == args.location)
                    .ok_or_else(|| {
                        ToolError(
                            "skill location is not in the catalog; copy an advertised path exactly"
                                .into(),
                        )
                    })?;
                Read::Skill(skill.clone(), args.resource)
            }
            name if let Some(extension) = self.deferred_mcp(name) => match extension.effect(call) {
                Some(Ok(None)) => Read::Mcp(extension.clone(), call.clone()),
                Some(Err(error)) => {
                    let text = format!("error: {error}");
                    let text = if from_call {
                        crate::cap_at(&text, 2048)
                    } else {
                        text
                    };
                    return Err(ToolError(format!("{name} failed: {text}")));
                }
                _ => return Err(ToolError(format!("deferred reads cannot call {name:?}"))),
            },
            _ => {
                return Err(ToolError(format!(
                    "deferred reads cannot call {:?}",
                    call.name
                )));
            }
        };
        Ok(PreparedRead {
            directory: self.directory.clone(),
            observations: self.observations.clone(),
            read,
        })
    }
}

impl PreparedRead {
    /// Consumes the capability using the canonical builtin implementation.
    /// Commit what a file read saw only after its reply reaches the program.
    pub fn execute(self, cancel: &AtomicBool) -> (ToolResult, codemode::Data, Option<Seen>) {
        let failed = |error| {
            (
                cap(ToolResult::failure(error)),
                codemode::Data::FromText,
                None,
            )
        };
        if cancel.load(Ordering::Acquire) {
            return (
                ToolResult::cancelled("the resolve was interrupted before the read ran"),
                codemode::Data::FromText,
                None,
            );
        }
        let unseen = |(result, data)| (result, data, None);
        let outcome = match self.read {
            Read::File(args) => files::read_unrecorded(
                &self.directory,
                args,
                crate::Returns::Data,
                &self.observations,
            ),
            Read::Glob(args) => search::prepared_glob(&self.directory, &args, cancel).map(unseen),
            Read::Grep(args) => search::prepared_grep(&self.directory, &args, cancel).map(unseen),
            Read::Skill(skill, resource) => {
                let result =
                    crate::skills::read(std::slice::from_ref(&skill), &skill.path, &resource)
                        .map_or_else(ToolResult::failure, ToolResult::text);
                let (result, data) = crate::result_with_data(result);
                return (cap(result), data, None);
            }
            Read::Mcp(extension, call) => {
                let (result, data) = crate::result_with_data(
                    extension
                        .execute(&call, cancel)
                        .unwrap_or_else(|| ToolResult::failure("MCP tool is no longer offered")),
                );
                let (result, data) = crate::bounded(&call.name, cap(result), data);
                return (result, data, None);
            }
        };
        match outcome {
            // a deferred reply is retained encoded, so escaping counts here.
            Ok((result, data, seen)) => match data
                .as_ref()
                .map(|data| encoded_size(data, codemode::MAX_DATA))
            {
                Some(Err(error)) => failed(error),
                _ => (
                    cap(result),
                    data.map_or(codemode::Data::FromText, codemode::Data::Value),
                    seen,
                ),
            },
            Err(error) if error.0 == search::INTERRUPTED => (
                ToolResult::cancelled(search::INTERRUPTED),
                codemode::Data::FromText,
                None,
            ),
            Err(error) => failed(error),
        }
    }
}

/// Counts full borrowed JSON, including escaping and metadata, without encoding
/// into a temporary String or retaining a second copy of file/search content.
pub(crate) fn encoded_size(
    value: &(impl serde::Serialize + ?Sized),
    limit: usize,
) -> Result<usize> {
    struct Counter {
        bytes: usize,
        limit: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes) {
                return Err(std::io::Error::other(
                    "deferred structured data exceeds the byte limit; select fewer lines or matches, or use shell for one long line",
                ));
            }
            self.bytes += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, limit };
    serde_json::to_writer(&mut counter, value).map_err(|error| ToolError(error.to_string()))?;
    Ok(counter.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "read".into(),
            name: name.into(),
            arguments,
        }
    }

    #[test]
    fn preparation_is_inert_and_strict() {
        let tools = ToolSet::new(
            PathBuf::from("/missing/deferred-fixture"),
            std::collections::BTreeMap::default(),
        );
        assert!(
            tools
                .prepare_read(&call("read_file", json!({"path":"missing"})))
                .is_ok()
        );
        for call in [
            call("write_file", json!({"path":"x","content":"x"})),
            call("shell", json!({"action":"list"})),
            call("read_file", json!({"path":"x","extra":true})),
            call("read_file", json!({"path":1})),
            call("glob_files", json!({"pattern":""})),
            call("grep_files", json!({"query":"["})),
            call("glob_files", json!({"pattern":"*","limit":1001})),
            call("grep_files", json!({"query":"x","limit":u64::MAX})),
        ] {
            assert!(tools.prepare_read(&call).is_err(), "{}", call.name);
        }
        assert!(
            tools
                .prepare_read(&call("glob_files", json!({"pattern":"*","limit":0})))
                .is_ok()
        );
        assert!(
            tools
                .prepare_read(&call("grep_files", json!({"query":"x","limit":1000})))
                .is_ok()
        );
    }

    #[test]
    fn prepared_execution_retains_canonical_read_data() {
        let root = std::env::temp_dir().join(format!("ev-prepared-read-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("file"), "a\r\nb\r\nc").unwrap();
        let tools = ToolSet::new(root.clone(), std::collections::BTreeMap::default());
        let request = call(
            "read_file",
            json!({"path":"file","start_line":2,"line_count":1}),
        );
        let (expected, expected_data) = tools.execute_structured(&request, &AtomicBool::new(false));
        let (actual, actual_data, _) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert_eq!(actual.text, expected.text);
        assert_eq!(actual.failed, expected.failed);
        assert_eq!(
            serde_json::to_value(actual_data).unwrap(),
            serde_json::to_value(expected_data).unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn data_over_the_limit_fails_the_call_with_a_way_forward() {
        let root =
            std::env::temp_dir().join(format!("ev-prepared-oversized-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("line"), "x".repeat(codemode::MAX_DATA + 1)).unwrap();
        std::fs::write(
            root.join("lines"),
            format!("{}\n", "x".repeat(1023)).repeat(3000),
        )
        .unwrap();
        std::fs::write(
            root.join("escaped"),
            "\"".repeat(codemode::MAX_DATA / 2 + 1),
        )
        .unwrap();
        let tools = ToolSet::new(root.clone(), std::collections::BTreeMap::default());
        let off = AtomicBool::new(false);
        let read = |path| call("read_file", json!({"path":path}));
        for (request, deferred_only, says, avoids) in [
            (read("line"), false, "shell", "start_line"),
            (read("lines"), false, "start_line", "shell"),
            (read("escaped"), true, "byte limit", "window"),
            (
                call("grep_files", json!({"query":"x","path":"line"})),
                false,
                "byte limit",
                "window",
            ),
        ] {
            let (result, data, _) = tools.prepare_read(&request).unwrap().execute(&off);
            let eager = tools.execute_structured(&request, &off);
            let outcomes = if deferred_only {
                vec![(result, data)]
            } else {
                vec![(result, data), eager]
            };
            for (result, data) in outcomes {
                assert!(result.failed, "{}", result.text);
                assert!(result.text.contains("byte limit"), "{}", result.text);
                assert!(result.text.contains(says), "{}", result.text);
                assert!(!result.text.contains(avoids), "{}", result.text);
                assert!(matches!(data, codemode::Data::FromText));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_search_counts_escaped_lines_and_many_file_aggregate() {
        let root = std::env::temp_dir().join(format!(
            "ev-prepared-escaped-overflow-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // raw content fits 2 MiB in aggregate; escaped JSON does not.
        let content = "\"\\\t".repeat(30_000);
        assert!(content.len() * 16 < codemode::MAX_DATA);
        for index in 0..16 {
            std::fs::write(root.join(format!("file-{index:02}\"\\name")), &content).unwrap();
        }
        let tools = ToolSet::new(root.clone(), std::collections::BTreeMap::default());
        let request = call("grep_files", json!({"query":".","limit":1000}));
        let (result, data, _) = tools
            .prepare_read(&request)
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert!(
            result.failed,
            "encoded aggregate overflow must fail explicitly"
        );
        assert!(result.text.contains("structured data exceeds"));
        assert!(matches!(data, codemode::Data::FromText));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_search_preserves_order_limits_and_exact_escaped_data_when_small() {
        let root =
            std::env::temp_dir().join(format!("ev-prepared-small-search-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (name, content) in [
            ("a\"name", "needle \"\\\t\nneedle second\n"),
            ("b", "needle third\n"),
        ] {
            std::fs::write(root.join(name), content).unwrap();
        }
        let tools = ToolSet::new(root.clone(), std::collections::BTreeMap::default());
        for request in [
            call("glob_files", json!({"pattern":"*","limit":1})),
            call("glob_files", json!({"pattern":"*","limit":2})),
            call("grep_files", json!({"query":"needle","limit":1})),
            call("grep_files", json!({"query":"needle","limit":3})),
            call(
                "grep_files",
                json!({"query":"needle","path":"b","include":"b"}),
            ),
        ] {
            let (expected, expected_data) =
                tools.execute_structured(&request, &AtomicBool::new(false));
            let (actual, actual_data, _) = tools
                .prepare_read(&request)
                .unwrap()
                .execute(&AtomicBool::new(false));
            assert_eq!(actual.failed, expected.failed);
            assert_eq!(actual.text, expected.text);
            assert_eq!(
                serde_json::to_value(actual.facts).unwrap(),
                serde_json::to_value(expected.facts).unwrap()
            );
            assert_eq!(
                serde_json::to_value(actual_data).unwrap(),
                serde_json::to_value(expected_data).unwrap()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
