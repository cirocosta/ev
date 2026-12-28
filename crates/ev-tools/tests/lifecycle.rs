use ev_protocol::model::ToolCall;
use ev_tools::{Result, ToolExtension, ToolResult, ToolSet};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: "test".into(),
        name: name.into(),
        arguments,
    }
}
fn tools(path: &std::path::Path) -> ToolSet {
    ToolSet::new(path.into(), std::env::vars().collect())
}
#[test]
fn named_csv_keeps_strings_and_physical_spans() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancel = AtomicBool::new(false);
    std::fs::write(
        directory.path().join("cells.csv"),
        "name,note\r\n0007,\"comma, \"\"quote\"\"\r\nnext\"\r\n8,\r\n",
    )
    .unwrap();
    let named = call(
        "read_file",
        json!({"path":"cells.csv","format":"csv_header"}),
    );
    let want = json!([
        {"start_line":2,"end_line":3,"value":{"name":"0007","note":"comma, \"quote\"\r\nnext"}},
        {"start_line":4,"end_line":4,"value":{"name":"8","note":""}},
    ]);
    let direct = tools.execute(&named, &cancel);
    assert!(!direct.failed, "{}", direct.text);
    let direct: Value = serde_json::from_str(&direct.text).unwrap();
    assert_eq!(direct["rows"], want);
    assert_eq!(direct["total_lines"], 4);
    assert_eq!(direct["truncated"], false);
    let (result, nested) = tools.execute_structured(&named, &cancel);
    assert!(!result.failed, "{}", result.text);
    assert!(!result.text.contains("0007"));
    let ev_tools::codemode::Data::Value(nested) = nested else {
        panic!("missing nested CSV data")
    };
    assert_eq!(nested, direct);
    let (result, deferred, seen) = tools.prepare_read(&named).unwrap().execute(&cancel);
    assert!(!result.failed, "{}", result.text);
    assert!(seen.is_none());
    let ev_tools::codemode::Data::Value(deferred) = deferred else {
        panic!("missing deferred CSV data")
    };
    assert_eq!(deferred, direct);
    let plain = tools.execute(&call("read_file", json!({"path":"cells.csv"})), &cancel);
    assert!(!plain.failed);
    assert!(plain.text.starts_with("1: name,note"));
}

fn check_bom_header(source: &str, key: &str) {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    std::fs::write(
        directory.path().join("cells.csv"),
        format!("{source},\"\u{feff}two\r\nlines\"\r\n\u{feff}01,\"a\r\nb\"\r\n"),
    )
    .unwrap();
    let named = call(
        "read_file",
        json!({"path":"cells.csv","format":"csv_header"}),
    );
    let result = tools.execute(&named, &AtomicBool::new(false));
    assert!(!result.failed, "{}", result.text);
    let data: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(data["total_lines"], 4);
    assert_eq!(
        data["rows"],
        json!([{"start_line":3,"end_line":4,"value":{(key):"\u{feff}01","\u{feff}two\r\nlines":"a\r\nb"}}])
    );
}

#[test]
fn named_csv_strips_one_initial_bom_before_unquoted_header() {
    check_bom_header("\u{feff}id", "id");
    check_bom_header("\u{feff}\u{feff}id", "\u{feff}id");
}

#[test]
fn named_csv_accepts_initial_bom_before_quoted_header() {
    check_bom_header("\u{feff}\"id\"", "id");
}

#[test]
fn named_csv_rejects_bad_headers_and_records_without_partial_rows() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancel = AtomicBool::new(false);
    let path = directory.path().join("cells.csv");
    let named = call(
        "read_file",
        json!({"path":"cells.csv","format":"csv_header"}),
    );
    for (source, diagnostic) in [
        ("", "missing header"),
        ("one,one\n1,2\n", "duplicate header"),
        ("\u{feff}one,one\n1,2\n", "duplicate header"),
        ("\u{feff},two\n1,2\n", "blank header"),
        ("one, \n1,2\n", "blank header"),
        ("one,two\n1,2\n3\n", "physical line 3"),
        ("one\n\"incomplete\n", "unterminated quoted field"),
    ] {
        std::fs::write(&path, source).unwrap();
        let (result, data) = tools.execute_structured(&named, &cancel);
        assert!(
            result.failed && result.text.contains(diagnostic),
            "{}",
            result.text
        );
        assert!(matches!(data, ev_tools::codemode::Data::FromText));
    }
}

#[test]
fn named_csv_rejects_line_windows_in_deferred_preflight() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancel = AtomicBool::new(false);
    for args in [
        json!({"path":"missing.csv","format":"csv_header","start_line":2}),
        json!({"path":"missing.csv","format":"csv_header","start_line":0}),
        json!({"path":"missing.csv","format":"csv_header","line_count":1}),
        json!({"path":"missing.csv","format":"csv_header","line_count":0}),
    ] {
        let read = call("read_file", args);
        let Err(error) = tools.prepare_read(&read) else {
            panic!("preflight accepted invalid window: {}", read.arguments);
        };
        assert!(error.to_string().contains("requires the whole file"));
        for result in [
            tools.execute(&read, &cancel),
            tools.execute_structured(&read, &cancel).0,
        ] {
            assert!(
                result.failed && result.text.contains("requires the whole file"),
                "{}",
                result.text
            );
        }
    }
}

#[test]
fn named_csv_bounds_input_columns_and_encoded_output() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancel = AtomicBool::new(false);
    let path = directory.path().join("cells.csv");
    let named = call(
        "read_file",
        json!({"path":"cells.csv","format":"csv_header"}),
    );
    let header = (0..4097)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    std::fs::write(&path, header).unwrap();
    let result = tools.execute(&named, &cancel);
    assert!(
        result.failed && result.text.contains("exceeds 4096 columns"),
        "{}",
        result.text
    );

    let long_header = "abc".repeat(1000);
    std::fs::write(&path, format!("{long_header}\n{}", "x\n".repeat(1600))).unwrap();
    let direct = tools.execute(&named, &cancel);
    assert!(
        direct.failed && direct.text.contains("encoded bytes"),
        "{}",
        direct.text
    );
    let (nested, data) = tools.execute_structured(&named, &cancel);
    assert!(
        nested.failed && nested.text.contains("encoded bytes"),
        "{}",
        nested.text
    );
    assert!(matches!(data, ev_tools::codemode::Data::FromText));

    std::fs::write(&path, "x".repeat(ev_tools::MAX_OUTPUT + 1)).unwrap();
    let direct = tools.execute(&named, &cancel);
    assert!(
        direct.failed && direct.text.contains("at most 65536 bytes"),
        "{}",
        direct.text
    );
}

#[test]
fn missing_path_hints_sample_names_without_contents_and_bound_ancestors() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancelled = AtomicBool::new(false);
    std::fs::write(directory.path().join("near\n\"by"), "SECRET CONTENT").unwrap();
    let result = tools.execute(
        &call("read_file", json!({"path":"missing/parents/file"})),
        &cancelled,
    );
    assert!(result.failed);
    assert!(result.text.contains("discovery hint:"));
    assert!(result.text.contains("near\\n\\\"by"));
    assert!(!result.text.contains("SECRET CONTENT"));
    assert!(
        result.text.split("discovery hint:").nth(1).unwrap().len() + "discovery hint:".len()
            <= 1024
    );
    let result = tools.execute(
        &call("read_file", json!({"path":"absent/".repeat(7)+"file"})),
        &cancelled,
    );
    assert!(result.failed);
    assert!(!result.text.contains("discovery hint:"));
}
#[test]
fn non_utf8_shell_facts_count_original_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let observe = |args| {
        let result = tools.execute(&call("shell", args), &AtomicBool::new(false));
        assert!(!result.failed, "{}", result.text);
        result.facts.unwrap().shell.unwrap()
    };
    // Each observation counts only the bytes since the previous one.
    let mut facts = observe(json!({"command":"printf '\\377'","yield_ms":0}));
    let mut bytes = facts.output_bytes;
    let deadline = Instant::now() + Duration::from_secs(20);
    while facts.background {
        assert!(Instant::now() < deadline, "printf did not exit");
        facts = observe(json!({"action":"poll","id":facts.id,"yield_ms":1000}));
        bytes += facts.output_bytes;
    }
    assert_eq!(facts.exit_code, Some(0));
    assert_eq!(bytes, 1);
}
#[test]
fn stop_retains_final_process_output() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let cancelled = AtomicBool::new(false);
    let result=tools.execute(&call("shell",json!({"action":"run","command":"trap 'printf final; exit 0' TERM; printf ready; while :; do sleep 0.02; done","yield_ms":40})),&cancelled);
    assert!(!result.failed);
    let observation: Value = serde_json::from_str(&result.text).unwrap();
    // `ready` is printed after the trap is set: until the output says it,
    // a TERM would find the shell with no trap and end it with no output
    let mut seen = observation["output"].as_str().unwrap().to_owned();
    let started = Instant::now();
    while !seen.contains("ready") {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no ready: {seen:?}"
        );
        let polled = tools.execute(
            &call(
                "shell",
                json!({"action":"poll","id":observation["id"],"yield_ms":50}),
            ),
            &cancelled,
        );
        assert!(!polled.failed, "{}", polled.text);
        let polled: Value = serde_json::from_str(&polled.text).unwrap();
        seen.push_str(polled["output"].as_str().unwrap());
    }
    let result = tools.execute(
        &call("shell", json!({"action":"stop","id":observation["id"]})),
        &cancelled,
    );
    assert!(!result.failed, "{}", result.text);
    let observation: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(observation["running"], false);
    assert!(
        observation["output"].as_str().unwrap().contains("final"),
        "{observation}"
    );
}
#[test]
#[cfg(target_os = "linux")]
fn escaped_descendant_pipe_does_not_block_owner_close() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let result=tools.execute(&call("shell",json!({"action":"run","command":"setsid sleep 20 & printf '%s' \"$!\"","yield_ms":1000})),&AtomicBool::new(false));
    assert!(!result.failed, "{}", result.text);
    let observation: Value = serde_json::from_str(&result.text).unwrap();
    let pid = observation["output"]
        .as_str()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let start = Instant::now();
    tools.close();
    let elapsed = start.elapsed();
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    );
    assert!(elapsed < Duration::from_secs(2), "close took {elapsed:?}");
}
struct Extension {
    begun: AtomicUsize,
    ended: AtomicUsize,
    calls: Mutex<Vec<String>>,
}
impl ToolExtension for Extension {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        vec![ev_protocol::model::ToolSpec {
            name: "custom".into(),
            description: "fixture".into(),
            parameters: json!({"type":"object"}).into(),
        }]
    }
    fn effect(&self, call: &ToolCall) -> Option<Result<Option<String>>> {
        (call.name == "custom").then(|| Ok(Some("fixture effect".into())))
    }
    fn execute(&self, call: &ToolCall, _: &AtomicBool) -> Option<ToolResult> {
        (call.name == "custom").then(|| {
            self.calls.lock().unwrap().push(call.id.clone());
            ToolResult::text("done")
        })
    }
    fn begin_turn(&self) {
        self.begun.fetch_add(1, Ordering::Relaxed);
    }
    fn end_turn(&self) {
        self.ended.fetch_add(1, Ordering::Relaxed);
    }
}
#[test]
fn extensions_obey_cancellation_and_turn_lifecycle() {
    let directory = tempfile::tempdir().unwrap();
    let extension = Arc::new(Extension {
        begun: AtomicUsize::new(0),
        ended: AtomicUsize::new(0),
        calls: Mutex::new(vec![]),
    });
    let tools = tools(directory.path()).with_extension(extension.clone());
    let call = call("custom", json!({}));
    tools.begin_turn();
    assert_eq!(tools.effect(&call).unwrap(), Some("fixture effect".into()));
    assert!(tools.execute(&call, &AtomicBool::new(true)).failed);
    assert_eq!(extension.calls.lock().unwrap().len(), 0);
    assert_eq!(tools.execute(&call, &AtomicBool::new(false)).text, "done");
    tools.end_turn();
    assert_eq!(extension.begun.load(Ordering::Relaxed), 1);
    assert_eq!(extension.ended.load(Ordering::Relaxed), 1);
}

#[test]
fn native_file_reads_reject_fifo_without_blocking_and_reject_oversized_descriptors() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("fifo");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let started = Instant::now();
    assert!(ev_tools::files::read_text(&fifo).is_err());
    assert!(started.elapsed() < Duration::from_secs(1));
    let oversized = directory.path().join("oversized");
    std::fs::File::create(&oversized)
        .unwrap()
        .set_len((16 << 20) + 1)
        .unwrap();
    assert!(ev_tools::files::read_text(&oversized).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn exited_shell_leader_remains_an_owned_group_anchor_until_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let tools = tools(root.path());
    let result = tools.execute(
        &call(
            "shell",
            json!({"action":"run","command":"exit 7","yield_ms":1000}),
        ),
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    let info = tools.shells();
    let pid = info[0].pid;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    assert!(stat.split_once(") ").unwrap().1.starts_with('Z'));
    tools.close();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn searches_give_programs_paths_as_their_text_shows_them() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(directory.path().join("orders/deep")).unwrap();
    std::fs::write(directory.path().join("orders/a.json"), "[1]\nneedle here\n").unwrap();
    std::fs::write(directory.path().join("orders/deep/b.json"), "[2]\n").unwrap();
    let tools = tools(directory.path());
    let run = |name: &str, arguments: serde_json::Value| {
        let call = ev_protocol::model::ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments,
        };
        tools.execute_structured(&call, &AtomicBool::new(false))
    };
    let (result, data) = run(
        "glob_files",
        serde_json::json!({"pattern":"**/*.json","path":"orders"}),
    );
    assert_eq!(
        result.text, "a.json\ndeep/b.json",
        "presentation text is unchanged"
    );
    let data = structured(data);
    assert_eq!(
        data,
        serde_json::json!({"matches":["a.json","deep/b.json"],"limited":false})
    );
    let (_, data) = run("grep_files", serde_json::json!({"query":"needle"}));
    let data = structured(data);
    assert_eq!(
        data["matches"],
        serde_json::json!([{"path":"orders/a.json","line":2,"text":"needle here"}])
    );
}

/// The lines a model reads by following each hint from the first page.
fn follow_hints(tools: &ToolSet, path: &str) -> (Vec<u64>, Vec<String>) {
    let (mut numbers, mut pages, mut start) = (Vec::new(), Vec::new(), 1);
    loop {
        let result = tools.execute(
            &call(
                "read_file",
                serde_json::json!({"path":path,"start_line":start,"line_count":2000}),
            ),
            &AtomicBool::new(false),
        );
        assert!(!result.failed, "{}", result.text);
        assert!(result.text.len() <= ev_tools::MAX_OUTPUT);
        assert!(!result.text.contains("bytes omitted"));
        let shown: Vec<u64> = result
            .text
            .lines()
            .filter_map(|line| line.split_once(": ")?.0.parse().ok())
            .collect();
        let end = result.facts.as_ref().unwrap().read.as_ref().unwrap().end;
        assert_eq!(shown.last(), Some(&end), "facts name the last line shown");
        numbers.extend(shown);
        let next = result
            .text
            .split_once("next start_line=")
            .map(|(_, rest)| rest.trim_end_matches(|c: char| !c.is_ascii_digit()));
        pages.push(result.text.clone());
        let Some(next) = next else {
            return (numbers, pages);
        };
        let next: u64 = next.parse().unwrap();
        // a page that does not advance would loop here forever.
        assert!(next > start, "{next} after {start}");
        start = next;
    }
}

#[test]
fn following_the_hint_of_a_large_window_reads_every_line() {
    let directory = tempfile::tempdir().unwrap();
    let lines = (1..=3000).fold(String::new(), |mut out, i| {
        let _ = writeln!(out, "{i} {}", "x".repeat(100));
        out
    });
    std::fs::write(directory.path().join("wide"), lines).unwrap();
    let (numbers, _) = follow_hints(&tools(directory.path()), "wide");
    assert_eq!(numbers, (1..=3000).collect::<Vec<u64>>());
}

fn structured(data: ev_tools::codemode::Data) -> serde_json::Value {
    let ev_tools::codemode::Data::Value(data) = data else {
        panic!("not a value")
    };
    data
}

#[test]
fn a_long_line_shows_its_start_while_a_program_reads_it_whole() {
    let directory = tempfile::tempdir().unwrap();
    let long = "é".repeat(ev_tools::MAX_OUTPUT);
    let content = format!("first\n{long}\nlast\n");
    std::fs::write(directory.path().join("long"), &content).unwrap();
    let tools = tools(directory.path());
    let (numbers, pages) = follow_hints(&tools, "long");
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(pages.len(), 1, "a long line spends no page of its own");
    assert!(pages[0].len() < 5 << 10, "{}", pages[0].len());
    assert!(pages[0].contains(&format!("of {} bytes", long.len())));
    assert!(pages[0].contains("sed -n '2p'"), "{}", pages[0]);
    assert!(pages[0].contains("data.content"), "{}", pages[0]);
    let read = call("read_file", serde_json::json!({"path":"long"}));
    let (_, data) = tools.execute_structured(&read, &AtomicBool::new(false));
    assert_eq!(structured(data)["content"], content.as_str());
}

#[test]
fn a_search_reports_the_files_it_could_not_search() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("huge"), "needle\n".repeat(800_000)).unwrap();
    std::fs::write(root.join("binary"), b"needle\0\n").unwrap();
    std::fs::write(root.join("latin"), b"needle \xe9\n").unwrap();
    std::fs::write(root.join("plain"), "nothing here\n").unwrap();
    let tools = tools(root);
    let off = AtomicBool::new(false);
    // a file named outright is no exception.
    let huge = call("grep_files", json!({"query":"needle","path":"huge"}));
    let note = "[skipped 1 files: over 4 MiB, binary, not UTF-8 or unreadable]";
    assert_eq!(
        tools.execute(&huge, &off).text,
        format!("no matches\n{note}")
    );
    let tree = call("grep_files", json!({"query":"needle"}));
    let note = "[skipped 3 files: over 4 MiB, binary, not UTF-8 or unreadable]";
    let (result, data) = tools.execute_structured(&tree, &off);
    assert_eq!(result.text, format!("no matches\n{note}"));
    let data = structured(data);
    assert_eq!(data["skipped"], 3);
    // a deferred search reads the same way.
    let (prepared, data, _) = tools.prepare_read(&tree).unwrap().execute(&off);
    assert_eq!(prepared.text, result.text);
    let data = structured(data);
    assert_eq!(data["skipped"], 3);
    // what was searched and what was not filtered in is not a skip.
    let clean = call("grep_files", json!({"query":"nothing","include":"plain"}));
    let (result, data) = tools.execute_structured(&clean, &off);
    assert_eq!(result.text, "plain:1: nothing here");
    let data = structured(data);
    assert!(data.get("skipped").is_none());
}

#[test]
fn programs_read_whole_files_while_text_keeps_its_page() {
    let directory = tempfile::tempdir().unwrap();
    let lines = (1..=3000).fold(String::new(), |mut out, i| {
        let _ = writeln!(out, "line {i}");
        out
    });
    std::fs::write(directory.path().join("big"), &lines).unwrap();
    let tools = tools(directory.path());
    let call = ev_protocol::model::ToolCall {
        id: "c".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path":"big"}),
    };
    let (result, data) = tools.execute_structured(&call, &AtomicBool::new(false));
    let data = structured(data);
    assert_eq!(data["content"], lines.as_str());
    assert_eq!(
        (data["end_line"].as_u64(), data["truncated"].as_bool()),
        (Some(3000), Some(false))
    );
    assert_eq!(
        result.text.lines().filter(|l| l.contains(": line")).count(),
        2000
    );
    assert!(result.text.ends_with("[the program read lines 1-3000]\n"));
    // ordinary calls keep the default page.
    let plain = tools.execute(&call, &AtomicBool::new(false));
    assert!(plain.text.contains("next start_line=201"));
}

#[test]
fn a_program_step_that_outlives_its_yield_fails_and_keeps_its_output() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let run = call(
        "shell",
        serde_json::json!({"command":"printf early; sleep 0.4; printf late","yield_ms":100}),
    );
    let (result, _) = tools.execute_structured(&run, &off);
    assert!(result.failed, "{}", result.text);
    assert!(
        result.text.contains("sh1 is still running"),
        "{}",
        result.text
    );
    // the program saw none of it, so a poll must show all of it.
    let poll = call(
        "shell",
        serde_json::json!({"action":"poll","id":"sh1","yield_ms":5000}),
    );
    let observed: serde_json::Value =
        serde_json::from_str(&tools.execute(&poll, &off).text).unwrap();
    assert_eq!(observed["output"], "earlylate");
    assert_eq!(observed["running"], false);
    // a direct call only observes: the model decides what comes next.
    let direct = call(
        "shell",
        serde_json::json!({"command":"sleep 0.2","yield_ms":0}),
    );
    assert!(!tools.execute(&direct, &off).failed);
}

fn program_reads(data: ev_tools::codemode::Data) -> Value {
    let ev_tools::codemode::Data::Json(text) = data else {
        panic!("not an observation kept apart from its text")
    };
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_finished_command_never_fails_for_its_encoded_size() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let ran = directory.path().join("ran");
    // control bytes encode to six bytes and an invalid byte to a three-byte
    // U+FFFD, so all of these pass the data limit.
    for (tool, byte, size) in [
        ("shell", r"\001", 600_000),
        ("experiment", r"\001", 600_000),
        ("shell", r"\001", 1 << 20),
        ("shell", r"\377", 1_000_000),
    ] {
        let _ = std::fs::remove_file(&ran);
        // BSD tr in a UTF-8 locale writes \377 as the two-byte U+00FF.
        let command =
            format!("touch ran; head -c {size} /dev/zero | LC_ALL=C tr '\\0' '{byte}'; exit 3");
        let arguments = if tool == "shell" {
            json!({"command":command})
        } else {
            json!({"hypothesis":"h","expected":"e","command":command})
        };
        let (result, data) = tools.execute_structured(&call(tool, arguments), &off);
        assert!(!result.failed, "{tool} {byte}: {:.200}", result.text);
        assert!(ran.exists());
        assert!(result.facts.unwrap().shell.unwrap().truncated);
        assert!(result.text.len() <= ev_tools::MAX_OUTPUT);
        let shown: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(shown["exit_code"], 3, "{tool} {byte}");
        assert_eq!(shown["truncated"], true);
        assert!(
            shown["output"]
                .as_str()
                .unwrap()
                .contains(" bytes omitted]")
        );
        // the program reads all the shell kept, whatever that encodes to.
        let data = program_reads(data);
        assert_eq!(data["exit_code"], 3, "{tool} {byte}");
        assert_eq!(data["output"].as_str().unwrap().chars().count(), size);
    }
}

#[test]
fn polling_a_finished_command_never_fails_for_its_encoded_size() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let command = r"sleep 0.2; head -c 600000 /dev/zero | tr '\0' '\001'; exit 3";
    let run = call("shell", json!({"command":command,"yield_ms":0}));
    assert!(!tools.execute(&run, &off).failed);
    let poll = call("shell", json!({"action":"poll","id":"sh1","yield_ms":5000}));
    let (result, data) = tools.execute_structured(&poll, &off);
    assert!(!result.failed, "{:.200}", result.text);
    assert_eq!(program_reads(data)["exit_code"], 3);
}

#[test]
fn a_program_step_with_no_real_wait_never_starts() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let ran = directory.path().join("ran");
    for yield_ms in [0, 99] {
        for (tool, arguments) in [
            ("shell", json!({"command":"touch ran","yield_ms":yield_ms})),
            (
                "experiment",
                json!({"hypothesis":"h","expected":"e","command":"touch ran","yield_ms":yield_ms}),
            ),
        ] {
            let (result, _) = tools.execute_structured(&call(tool, arguments), &off);
            assert!(result.failed, "{tool} {yield_ms}: {}", result.text);
            assert!(result.text.contains("did not start"), "{}", result.text);
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(!ran.exists());
    // nothing waits on the answer to a poll, so zero stays a plain check.
    let run = call("shell", json!({"command":"exit 4","yield_ms":100}));
    let (result, _) = tools.execute_structured(&run, &off);
    let started = result.facts.unwrap().shell.unwrap();
    // a valid wait admits the shell; it does not promise completion within 100 ms.
    assert_eq!(started.id, "sh1");
    let poll = call("shell", json!({"action":"poll","id":"sh1","yield_ms":0}));
    assert!(!tools.execute_structured(&poll, &off).0.failed);
}

#[test]
fn file_tools_refuse_a_read_only_file_before_any_effect() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("kite.py");
    std::fs::write(&path, "RATE = 19\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    // root writes through any mode, and so would its shell.
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        return;
    }
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    for run in [
        call(
            "edit_file",
            json!({"path":"kite.py","old_string":"RATE","new_string":"TAX_RATE"}),
        ),
        call("write_file", json!({"path":"kite.py","content":"gone\n"})),
    ] {
        for result in [
            tools.execute(&run, &off),
            tools.execute_structured(&run, &off).0,
        ] {
            assert!(result.failed, "{}: {}", run.name, result.text);
            assert!(result.text.contains("read-only"), "{}", result.text);
            assert!(result.text.contains("kite.py"), "{}", result.text);
            assert!(result.facts.is_none());
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "RATE = 19\n");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o444);
        // no temporary file stays behind, so the failure has no effect at all.
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
    // a link to it reaches the same file, for an edit and a write.
    std::os::unix::fs::symlink("kite.py", directory.path().join("alias")).unwrap();
    let write = call("write_file", json!({"path":"alias","content":"gone\n"}));
    assert!(tools.execute(&write, &off).failed);
    // a writable file and a new one are unaffected.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!tools.execute(&write, &off).failed);
    let new = call("write_file", json!({"path":"sub/new.py","content":"x"}));
    assert!(!tools.execute(&new, &off).failed);
}

#[test]
fn a_shell_list_keeps_every_handle_however_long_the_commands() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let command = format!(": '{}'", "x".repeat(4096));
    for _ in 0..32 {
        let run = tools.execute(&call("shell", json!({"command":command})), &off);
        assert!(!run.failed, "{}", run.text);
    }
    let list = call("shell", json!({"action":"list"}));
    let direct = tools.execute(&list, &off);
    let shells: Vec<Value> = serde_json::from_str(&direct.text).unwrap();
    assert_eq!(shells.len(), 32);
    assert!(shells[0]["command"].as_str().unwrap().contains("omitted"));
    // a program still reads whole commands.
    let (_, data) = tools.execute_structured(&list, &off);
    let ev_tools::codemode::Data::Json(data) = data else {
        panic!("not whole JSON")
    };
    let shells: Vec<Value> = serde_json::from_str(&data).unwrap();
    assert_eq!(shells[0]["command"], command.as_str());
}

#[test]
fn a_bad_search_path_or_shell_cwd_is_named() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("f"), "").unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let missing = directory.path().join("nope");
    let missing = missing.display();
    let file = directory.path().join("f");
    let file = file.display();
    for (run, expected) in [
        (
            call("grep_files", json!({"query":"x","path":"nope"})),
            "error: nope: No such file".to_owned(),
        ),
        (
            call("glob_files", json!({"pattern":"*","path":"nope"})),
            "error: nope: No such file".to_owned(),
        ),
        (
            call("shell", json!({"command":"true","cwd":"nope"})),
            format!(
                "error: cannot start bash: No such file or directory (os error 2), cwd {missing}"
            ),
        ),
        (
            call("shell", json!({"command":"true","cwd":"f"})),
            format!("error: cannot start bash: Not a directory (os error 20), cwd {file}"),
        ),
    ] {
        let result = tools.execute(&run, &off);
        assert!(result.failed, "{}", result.text);
        assert!(result.text.starts_with(&expected), "{}", result.text);
    }
}

#[test]
fn a_file_tools_error_starts_with_the_file() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("a"), "one\none\n").unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let edit = |path: &str, old: &str| {
        call(
            "edit_file",
            json!({"path":path,"old_string":old,"new_string":"new"}),
        )
    };
    for (run, path, reason) in [
        (edit("zephyr.py", "x"), "zephyr.py", "No such file"),
        (edit("a", "absent"), "a", "old_string was not found"),
        (edit("a", "one"), "a", "occurs 2 times"),
        (
            call("read_file", json!({"path":"zephyr.py"})),
            "zephyr.py",
            "No such file",
        ),
        (
            call("write_file", json!({"path":"a/under","content":"x"})),
            "a/under",
            // macOS looks up the entry's stored name first and finds `a` is
            // no directory; Linux gets to creating the parent, which exists.
            if cfg!(target_os = "macos") {
                "Not a directory"
            } else {
                "File exists"
            },
        ),
    ] {
        let result = tools.execute(&run, &off);
        assert!(result.failed, "{}", result.text);
        let start = format!("error: {path}: ");
        assert!(result.text.starts_with(&start), "{}", result.text);
        assert!(result.text.contains(reason), "{}", result.text);
    }
    // an error that names the whole path already has no need of a second.
    std::fs::create_dir(directory.path().join("nested_dir")).unwrap();
    let read = tools.execute(&call("read_file", json!({"path":"nested_dir"})), &off);
    assert!(read.failed);
    assert_eq!(read.text.matches("nested_dir").count(), 1, "{}", read.text);
}

#[test]
fn an_oversized_read_asks_for_less_and_claims_no_effects() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let line = format!("{}\n", "x".repeat(100));
    let lines = ev_tools::codemode::MAX_DATA / line.len();
    std::fs::write(directory.path().join("big"), line.repeat(lines)).unwrap();
    let grep = call("grep_files", json!({"query":"x","limit":1 << 20}));
    let (result, _) = tools.execute_structured(&grep, &AtomicBool::new(false));
    assert!(result.failed, "{}", &result.text[..100]);
    let reason = result.text.lines().next().unwrap();
    assert!(reason.contains("narrower search"), "{reason}");
    assert!(!reason.contains("effects"), "{reason}");
}

#[test]
fn an_interrupted_step_says_so_and_leaves_its_command_running() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let flag = AtomicBool::new(false);
    let run = call("shell", json!({"command":"sleep 20"}));
    let (result, _) = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Release);
        });
        tools.execute_structured(&run, &flag)
    });
    assert!(result.failed, "{}", result.text);
    assert!(result.text.contains("interrupted"), "{}", result.text);
    assert!(result.text.contains("sh1 was still"), "{}", result.text);
    assert!(!result.text.contains("after"), "{}", result.text);
    assert!(result.facts.unwrap().shell.unwrap().background);
    let listed = tools.shells();
    assert!(listed[0].running, "the interrupt must not end the command");
}

#[test]
fn eviction_keeps_a_shell_whose_output_was_never_read() {
    let directory = tempfile::tempdir().unwrap();
    let tools = tools(directory.path());
    let off = AtomicBool::new(false);
    let run = |command: &str, yield_ms: u64| -> Value {
        let result = tools.execute(
            &call("shell", json!({"command":command,"yield_ms":yield_ms})),
            &off,
        );
        assert!(!result.failed, "{}", result.text);
        serde_json::from_str(&result.text).unwrap()
    };
    let poll = |id: &str| {
        tools.execute(
            &call("shell", json!({"action":"poll","id":id,"yield_ms":2000})),
            &off,
        )
    };
    // each batch exits after its run returned, leaving its output unread.
    let unread = |count: usize| {
        let ids: Vec<String> = (0..count)
            .map(|_| {
                run("sleep 0.2; printf unread", 0)["id"]
                    .as_str()
                    .unwrap()
                    .into()
            })
            .collect();
        let list = call("shell", json!({"action":"list"}));
        let deadline = Instant::now() + Duration::from_secs(10);
        // listing does not read output; wait until every shell has exited.
        while serde_json::from_str::<Vec<Value>>(&tools.execute(&list, &off).text)
            .unwrap()
            .iter()
            .any(|shell| shell["exit_code"].is_null())
        {
            assert!(Instant::now() < deadline, "shells did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        ids
    };
    let first = unread(1).remove(0);
    for _ in 1..32 {
        run("printf read", 2000);
    }
    // the registry is full; a read shell makes room.
    run("printf read", 2000);
    let kept = poll(&first);
    assert!(!kept.failed, "{}", kept.text);
    assert!(kept.text.contains("\"output\":\"unread\""), "{}", kept.text);
    // with only unread shells left, the oldest goes, and a poll says so.
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.extend(unread(8));
    }
    run("printf read", 2000);
    let dropped = poll(&ids[0]);
    assert!(dropped.failed);
    assert!(
        dropped.text.contains("output was dropped"),
        "{}",
        dropped.text
    );
}
