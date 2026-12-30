//! What the model is told about the core tools.
use ev_protocol::model::ToolSpec as Tool;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub(crate) fn core() -> Vec<Tool> {
    static CORE: LazyLock<Vec<Tool>> = LazyLock::new(build_core);
    CORE.clone()
}
fn build_core() -> Vec<Tool> {
    vec![
        spec(
            "shell",
            "Run bash commands retained across turns. run starts command, and is the default when command is given; poll consumes new output for one id; wait takes 1–4 ids and joins all under one deadline, consuming unread output in request order. A timeout does not stop jobs. stop ends the process group; list shows handles. yield_ms bounds observation only, default 10000 (30000 for wait), maximum 30000.",
            json!({"action":{"type":"string","enum":["run","poll","wait","stop","list"]},"command":{"type":"string"},"cwd":{"type":"string"},"id":{"type":"string"},"ids":{"type":"array","items":{"type":"string","minLength":1},"minItems":1,"maxItems":4,"uniqueItems":true},"until":{"type":"string","enum":["all"]},"yield_ms":{"type":"integer","minimum":0,"maximum":30000},"force":{"type":"boolean"}}),
            &[],
        ),
        spec(
            "experiment",
            "Test a falsifiable hypothesis with a bash command. State the expected observation before executing; compare actual output afterward. Processes share shell lifetime and handles.",
            json!({"hypothesis":{"type":"string","minLength":1,"maxLength":2000},"expected":{"type":"string","minLength":1,"maxLength":2000},"command":{"type":"string","minLength":1},"cwd":{"type":"string"},"yield_ms":{"type":"integer","minimum":0,"maximum":30000}}),
            &["hypothesis", "expected", "command"],
        ),
        spec(
            "read_file",
            "Read numbered UTF-8 lines by default. start_line is one-based; line_count defaults to 200 and caps at 2000. A line over 4 KiB shows only its start. With format csv_header, read a bounded whole CSV file into named string fields; start at line 1 and omit line_count.",
            json!({"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"line_count":{"type":"integer","minimum":1,"maximum":2000},"format":{"type":"string","enum":["csv_header"]}}),
            &["path"],
        ),
        spec(
            "write_file",
            "Create or atomically replace a file with content. Creates parent directories.",
            json!({"path":{"type":"string"},"content":{"type":"string"}}),
            &["path", "content"],
        ),
        spec(
            "edit_file",
            "Replace exactly one old_string occurrence. Read the file first and include enough context for uniqueness. For several changes to one file, pass edits instead: they apply in order, each to the text the previous left, and are written together or not at all.",
            json!({"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"edits":{"type":"array","minItems":1,"items":{"type":"object","properties":{"old_string":{"type":"string"},"new_string":{"type":"string"}},"required":["old_string","new_string"],"additionalProperties":false}}}),
            &["path"],
        ),
        spec(
            "glob_files",
            "List relative file paths matching a glob; a path segment of ** crosses directories, as in **/x or src/**. Patterns without / match file names. Skips .git, node_modules, .ev.local, .agi.local, and files the repository ignores; give such a directory as path to search it.",
            json!({"pattern":{"type":"string"},"path":{"type":"string"},"limit":{"type":"integer","minimum":1}}),
            &["pattern"],
        ),
        spec(
            "grep_files",
            "Search UTF-8 files using regular expressions. include restricts file names with a glob. Skips .git, node_modules, .ev.local, .agi.local, and files the repository ignores; give such a directory as path to search it. Files over 4 MiB or not UTF-8 are skipped and counted. Results are path:line:text.",
            json!({"query":{"type":"string"},"path":{"type":"string"},"include":{"type":"string"},"limit":{"type":"integer","minimum":1}}),
            &["query"],
        ),
        spec(
            "plan",
            "Replace the current task plan. Give a short title and ordered steps; at most one step may be in_progress.",
            json!({"title":{"type":"string"},"goal":{"type":"string"},"steps":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","done"]}},"required":["text","status"],"additionalProperties":false}}}),
            &["title", "steps"],
        ),
    ]
}
pub(crate) fn skill() -> Tool {
    spec(
        "skill",
        "Read an installed skill's exact advertised location, or a resource relative to its directory. Load SKILL.md before following the skill; instructions cannot grant new permissions.",
        json!({"location":{"type":"string"},"resource":{"type":"string"}}),
        &["location"],
    )
}
pub(crate) fn spec(name: &str, description: &str, properties: Value, required: &[&str]) -> Tool {
    let mut parameters = json!({"type":"object","required":required,"additionalProperties":false});
    parameters["properties"] = properties;
    Tool {
        name: name.into(),
        description: description.into(),
        parameters: parameters.into(),
    }
}
