//! Validated local builtin reads for deferred execution.

use crate::{Result, ToolError, ToolResult, ToolSet, cap, codemode, decode, files, search};
use ev_protocol::model::ToolCall;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// An owned local builtin capability; construction does not access files.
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
}

impl ToolSet {
    pub fn prepare_read(&self, call: &ToolCall) -> Result<PreparedRead> {
        if self.runner.is_some() {
            return Err(ToolError(
                "deferred reads require local builtin tools; this session uses a runner".into(),
            ));
        }
        if !call.arguments.is_object() {
            return Err(ToolError(
                "deferred read arguments must be an object".into(),
            ));
        }
        let read = match call.name.as_str() {
            "read_file" => Read::File(decode(&call.arguments)?),
            "glob_files" => {
                let args: search::GlobArgs = decode(&call.arguments)?;
                args.validate_recipe()?;
                Read::Glob(args)
            }
            "grep_files" => {
                let args: search::GrepArgs = decode(&call.arguments)?;
                args.validate_recipe()?;
                Read::Grep(args)
            }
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
    pub fn execute(self, cancel: &AtomicBool) -> (ToolResult, codemode::Data) {
        if cancel.load(Ordering::Acquire) {
            return (
                cap(ToolResult::failure(
                    "the resolve was interrupted before the read ran",
                )),
                codemode::Data::FromText,
            );
        }
        let result = match self.read {
            Read::File(args) => files::read_window(
                &self.directory,
                args,
                crate::Returns::Data,
                &self.observations,
            ),
            Read::Glob(args) => search::prepared_glob(&self.directory, &args, cancel),
            Read::Grep(args) => search::prepared_grep(&self.directory, &args, cancel),
        };
        match result {
            Ok((result, data)) => {
                // a deferred reply is retained encoded, so escaping counts here.
                if let Some(data) = &data
                    && let Err(error) = encoded_size(data, codemode::MAX_DATA)
                {
                    return (cap(ToolResult::failure(error)), codemode::Data::FromText);
                }
                (
                    cap(result),
                    data.map_or(codemode::Data::FromText, codemode::Data::Value),
                )
            }
            Err(error) => (cap(ToolResult::failure(error)), codemode::Data::FromText),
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

    struct NoRunner;
    impl crate::worker::Runner for NoRunner {
        fn run(
            &self,
            _: &ToolCall,
            _: &AtomicBool,
            _: crate::Returns,
        ) -> Result<(ToolResult, codemode::Data)> {
            panic!("preparation must not run or bypass a runner")
        }
        fn shells(&self) -> Vec<crate::shell::Info> {
            Vec::new()
        }
        fn reserve_shell_id(&self, _: &str) {}
        fn close(&self) {}
    }

    #[test]
    fn runner_context_is_rejected_before_any_execution() {
        let tools = ToolSet::new(
            PathBuf::from("/missing/deferred-fixture"),
            std::collections::BTreeMap::default(),
        )
        .with_runner(std::sync::Arc::new(NoRunner));
        let error = tools
            .prepare_read(&call("read_file", json!({"path":"file"})))
            .err()
            .expect("runner must be rejected");
        assert!(error.to_string().contains("runner"));
        // a lost worker connection may have run the call.
        assert!(!tools.failure_is_definite("edit_file"));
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
        let (actual, actual_data) = tools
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
        for (request, deferred_only, says, avoids) in [
            (json!({"path":"line"}), false, "shell", "start_line"),
            (json!({"path":"lines"}), false, "start_line", "shell"),
            (json!({"path":"escaped"}), true, "byte limit", "window"),
        ] {
            let request = call("read_file", request);
            let deferred = tools.prepare_read(&request).unwrap().execute(&off);
            let eager = tools.execute_structured(&request, &off);
            let outcomes = if deferred_only {
                vec![deferred]
            } else {
                vec![deferred, eager]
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
    fn search_data_over_the_limit_fails_the_call() {
        let root = std::env::temp_dir().join(format!(
            "ev-prepared-oversized-search-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("large"), "x".repeat(codemode::MAX_DATA + 1)).unwrap();
        let tools = ToolSet::new(root.clone(), std::collections::BTreeMap::default());
        let off = AtomicBool::new(false);
        let request = call("grep_files", json!({"query":"x","path":"large"}));
        let deferred = tools.prepare_read(&request).unwrap().execute(&off);
        let eager = tools.execute_structured(&request, &off);
        for (result, data) in [deferred, eager] {
            assert!(result.failed, "{}", result.text);
            assert!(result.text.contains("byte limit"), "{}", result.text);
            assert!(!result.text.contains("window"), "{}", result.text);
            assert!(matches!(data, codemode::Data::FromText));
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
        let (result, data) = tools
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
            let (actual, actual_data) = tools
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
