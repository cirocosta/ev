//! Conservative recognition of completed test output. Incomplete evidence has no facts.
use crate::cut;
use ev_protocol::{TestCase, TestFacts, TestFile, TestTotals};
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static test-output expression")
}
static RUNNERS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
    ("go",r"go\s+test"),("cargo",r"cargo\s+(\+\S+\s+)?test"),
    ("pytest",r"(pytest|py\.test|python3?\s+-m\s+pytest)"),("vitest",r"vitest"),("jest",r"jest"),
    ("js",r"(npm|pnpm|yarn|bun)\s+(run\s+)?test"),
].into_iter().map(|(name,pattern)| (name,re(&format!(r"(?:^|[;&|(])\s*(?:\w+=\S*\s+|(?:npx|bunx|exec|time|env|(?:uv|poetry|pnpm|yarn) (?:run|exec|dlx))(?:\s+-\S+(?:\s+[^-\s]\S*)?)*\s+)*(?:\S*/)?{pattern}(?:\s|$|[;&|)])")))).collect()
});
static ANSI: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[[0-9;]*[A-Za-z]"));

pub fn parse(command: &str, output: &str) -> Option<TestFacts> {
    let runner = RUNNERS
        .iter()
        .find(|(_, pattern)| pattern.is_match(command))?
        .0;
    let output = ANSI.replace_all(output, "").replace("\r\n", "\n");
    match runner {
        "go" => parse_go(&output),
        "cargo" => parse_cargo(&output),
        "pytest" => parse_pytest(&output),
        "vitest" => parse_js(&output, true),
        "jest" => parse_js(&output, false),
        "js" if output.contains("Test Files ") => parse_js(&output, true),
        "js" if output.contains("Test Suites:") => parse_js(&output, false),
        _ => None,
    }
}
fn facts(runner: &str, mut files: Vec<TestFile>, summary: Option<TestTotals>) -> Option<TestFacts> {
    let mut totals = TestTotals::default();
    for file in &mut files {
        file.tests = file.tests.max(file.cases.len() as u64);
        totals.tests += file.tests;
        for case in &file.cases {
            match case.status.as_str() {
                "fail" => totals.failed += 1,
                "skip" => totals.skipped += 1,
                _ => {}
            }
        }
    }
    files.retain(|file| file.tests > 0);
    if totals.tests == 0 {
        return None;
    }
    if let Some(summary) = summary {
        if totals.tests != summary.tests || totals.failed != summary.failed {
            return None;
        }
        totals.skipped = summary.skipped;
    }
    totals.passed = totals.tests.checked_sub(totals.failed + totals.skipped)?;
    Some(TestFacts {
        runner: runner.into(),
        files,
        totals,
    })
}
fn message(lines: &[String]) -> String {
    let start = lines
        .iter()
        .position(|s| !s.trim().is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|s| !s.trim().is_empty())
        .map_or(start, |i| i + 1);
    let lines = &lines[start..end];
    let indent = lines
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.len() - s.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let mut output = lines
        .iter()
        .take(40)
        .map(|s| {
            s.get(indent.min(s.len())..)
                .unwrap_or("")
                .trim_end_matches([' ', '\t', '\r'])
        })
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > 40 {
        output.push_str("\n...");
    }
    if output.len() > 4096 {
        output = format!("{}\n...", cut(&output, 4096));
    }
    output
}
fn index_file(files: &mut Vec<TestFile>, name: &str) -> usize {
    if let Some(index) = files.iter().position(|f| f.file == name) {
        index
    } else {
        files.push(TestFile {
            file: name.into(),
            ..TestFile::default()
        });
        files.len() - 1
    }
}
fn number(text: &str) -> u64 {
    text.parse().unwrap_or(0)
}
fn status(text: &str) -> String {
    match text {
        "PASS" | "pass" | "ok" | "PASSED" | "XPASS" | "✓" | "√" => "pass",
        "SKIP" | "skip" | "ignored" | "SKIPPED" | "XFAIL" | "○" | "✎" | "↓" => "skip",
        _ => "fail",
    }
    .into()
}

fn parse_cargo(output: &str) -> Option<TestFacts> {
    let binary = re(r"^\s+Running (?:unittests )?(\S+)");
    let doc = re(r"^\s+Doc-tests (\S+)");
    let running = re(r"^running \d+ tests?$");
    let case = re(r"^test (.+) \.\.\. (ok|FAILED|ignored)");
    let stdout = re(r"^---- (.+) stdout ----$");
    let result = re(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;");
    let panic = re(r"panicked at (?:'.*', )?([^\s:']+:\d+:\d+)");
    let (mut files, mut name, mut current, mut failed) =
        (Vec::<TestFile>::new(), String::new(), None, String::new());
    let mut blocks = BTreeMap::<String, Vec<String>>::new();
    for line in output.lines() {
        if let Some(m) = binary.captures(line) {
            name = if m[1].starts_with('/') {
                std::path::Path::new(&m[1])
                    .file_name()?
                    .to_string_lossy()
                    .into()
            } else {
                m[1].into()
            };
            continue;
        }
        if let Some(m) = doc.captures(line) {
            name = format!("doc-tests {}", &m[1]);
            continue;
        }
        if running.is_match(line) {
            if current.is_some() {
                return None;
            }
            files.push(TestFile {
                file: name.clone(),
                ..TestFile::default()
            });
            current = Some(files.len() - 1);
            continue;
        }
        let Some(index) = current else {
            continue;
        };
        if let Some(m) = result.captures(line) {
            let mut counted = [0u64; 3];
            for case in &mut files[index].cases {
                counted[match case.status.as_str() {
                    "pass" => 0,
                    "fail" => 1,
                    _ => 2,
                }] += 1;
                if case.status == "fail" {
                    let mut kept = Vec::new();
                    for line in blocks.get(&case.name).into_iter().flatten() {
                        if case.location.is_empty()
                            && let Some(m) = panic.captures(line)
                        {
                            case.location = m[1].into();
                            if !line.ends_with(':') {
                                kept.push(line.clone());
                            }
                            continue;
                        }
                        if !line.starts_with("note: run with `RUST_BACKTRACE") {
                            kept.push(line.clone());
                        }
                    }
                    case.message = message(&kept);
                }
            }
            if counted != [number(&m[1]), number(&m[2]), number(&m[3])] {
                return None;
            }
            current = None;
            failed.clear();
            blocks.clear();
            continue;
        }
        if let Some(m) = stdout.captures(line) {
            failed = m[1].into();
        } else if line == "failures:" {
            failed.clear();
        } else if !failed.is_empty() {
            blocks.entry(failed.clone()).or_default().push(line.into());
        } else if let Some(m) = case.captures(line) {
            files[index].cases.push(TestCase {
                name: m[1].into(),
                status: status(&m[2]),
                ..TestCase::default()
            });
        }
    }
    if current.is_some() {
        return None;
    }
    facts("cargo", files, None)
}

fn leaves(cases: &[TestCase]) -> Vec<TestCase> {
    cases
        .iter()
        .filter(|case| {
            let mut children = cases
                .iter()
                .filter(|child| child.name.starts_with(&format!("{}/", case.name)))
                .peekable();
            children.peek().is_none()
                || (case.status == "fail" && !children.any(|child| child.status == "fail"))
        })
        .cloned()
        .collect()
}
fn go_case(name: &str, state: &str, seconds: f64, lines: &[String]) -> TestCase {
    let mut case = TestCase {
        name: name.into(),
        status: status(state),
        duration_ms: std::time::Duration::try_from_secs_f64(seconds)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(0),
        ..TestCase::default()
    };
    if case.status != "pass" {
        let location = re(r"([\w.\-/]+_test\.go:\d+)");
        if let Some(start) = lines.iter().position(|line| line.starts_with("panic: ")) {
            let body = &lines[start..];
            let end = body
                .iter()
                .position(|line| line.starts_with("goroutine "))
                .unwrap_or(body.len());
            case.message = message(&body[..end]);
            case.location = body[end..]
                .iter()
                .find_map(|line| {
                    location.find(line).map(|m| {
                        std::path::Path::new(m.as_str())
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                    })
                })
                .unwrap_or_default();
        } else {
            case.message = message(lines);
            case.location = location
                .find(&case.message)
                .map_or(String::new(), |m| m.as_str().into());
        }
    }
    case
}
#[derive(Deserialize)]
struct GoEvent {
    #[serde(rename = "Action")]
    action: String,
    #[serde(rename = "Package", default)]
    package: String,
    #[serde(rename = "Test", default)]
    test: String,
    #[serde(rename = "Elapsed", default)]
    elapsed: f64,
    #[serde(rename = "Output", default)]
    output: String,
}
fn parse_go(output: &str) -> Option<TestFacts> {
    let frame = re(r"^=== (RUN|CONT|NAME|PAUSE)\s+(\S+)");
    let result = re(r"^\s*--- (PASS|FAIL|SKIP): (\S+) \((\d+(?:\.\d+)?)s\)");
    let package = re(r"^(ok|FAIL)\s+(\S+)\s");
    let mut files = Vec::<TestFile>::new();
    let mut logs = BTreeMap::<String, Vec<String>>::new();
    if output.trim_start().starts_with('{') {
        for line in output.lines() {
            let Ok(event) = serde_json::from_str::<GoEvent>(line) else {
                continue;
            };
            if event.package.is_empty() {
                continue;
            }
            let index = index_file(&mut files, &event.package);
            let key = format!("{}:{}", event.package, event.test);
            if event.action == "output" && !event.test.is_empty() {
                let text = event.output.trim_end_matches('\n');
                if !text.starts_with("=== ") && !result.is_match(text) {
                    logs.entry(key).or_default().push(text.into());
                }
            } else if ["pass", "fail", "skip"].contains(&event.action.as_str()) {
                if !event.test.is_empty() {
                    files[index].cases.push(go_case(
                        &event.test,
                        &event.action,
                        event.elapsed,
                        logs.get(&key).map_or(&[], Vec::as_slice),
                    ));
                } else if event.action == "fail"
                    && !files[index].cases.iter().any(|case| case.status == "fail")
                {
                    return None;
                }
            }
        }
        for file in &mut files {
            file.cases = leaves(&file.cases);
        }
        return facts("go", files, None);
    }
    let (mut current, mut cases, mut panicked, mut framed) = (
        String::new(),
        Vec::<TestCase>::new(),
        Vec::<String>::new(),
        false,
    );
    for line in output.lines() {
        if let Some(m) = frame.captures(line) {
            framed = true;
            current = m[2].into();
            continue;
        }
        if let Some(m) = result.captures(line) {
            cases.push(go_case(
                &m[2],
                &m[1],
                m[3].parse().unwrap_or(0.0),
                logs.get(&m[2]).map_or(&[], Vec::as_slice),
            ));
            current.clear();
            continue;
        }
        if let Some(m) = package.captures(line) {
            if !panicked.is_empty() {
                let failed = cases.iter_mut().rev().find(|c| c.status == "fail")?;
                let described = go_case(&failed.name, "fail", 0.0, &panicked);
                failed.message = described.message;
                failed.location = described.location;
            }
            let cases = leaves(&std::mem::take(&mut cases));
            if &m[1] == "FAIL" && !cases.iter().any(|c| c.status == "fail") {
                return None;
            }
            let index = index_file(&mut files, &m[2]);
            files[index].cases.extend(cases);
            current.clear();
            panicked.clear();
            logs.clear();
            continue;
        }
        if line.starts_with("panic: ") || !panicked.is_empty() {
            panicked.push(line.into());
        } else if !current.is_empty() && line.starts_with("    ") {
            logs.entry(current.clone()).or_default().push(line.into());
        }
    }
    if !framed || !cases.is_empty() || !current.is_empty() {
        return None;
    }
    facts("go", files, None)
}

fn parse_pytest(output: &str) -> Option<TestFacts> {
    let case = re(r"^(\S+?\.py)::(\S.*?) (PASSED|FAILED|SKIPPED|ERROR|XFAIL|XPASS)\b");
    let progress = re(r"^(\S+\.py) ([.FEsxX]+)\s*(\[\s*\d+%\])?$");
    let section = re(r"^=+ (.+?) =+$");
    let block = re(r"^_+ (.+?) _+$");
    let summary = re(r"^(FAILED|ERROR) (\S+?\.py)::(.+?)(?: - (.*))?$");
    let count = re(r"(\d+) (passed|failed|skipped|errors?|xfailed|xpassed)");
    let location = re(r"^(\S+\.py:\d+): ");
    let (mut files, mut active, mut heading, mut blocks, mut totals, mut confirmed) = (
        Vec::new(),
        String::new(),
        String::new(),
        BTreeMap::<String, Vec<String>>::new(),
        TestTotals::default(),
        false,
    );
    for line in output.lines() {
        if let Some(m) = section.captures(line) {
            heading = m[1].into();
            active.clear();
            if heading.contains(" in ") {
                for m in count.captures_iter(&heading) {
                    let n = number(&m[1]);
                    totals.tests += n;
                    confirmed = true;
                    match &m[2] {
                        "failed" | "error" | "errors" => totals.failed += n,
                        "skipped" | "xfailed" => totals.skipped += n,
                        _ => {}
                    }
                }
            }
            continue;
        }
        match heading.as_str() {
            "FAILURES" | "ERRORS" => {
                if let Some(m) = block.captures(line) {
                    active = m[1]
                        .trim_start_matches("ERROR at setup of ")
                        .trim_start_matches("ERROR at teardown of ")
                        .into();
                } else if !active.is_empty() {
                    blocks.entry(active.clone()).or_default().push(line.into());
                }
            }
            "short test summary info" => {
                if let Some(m) = summary.captures(line) {
                    let index = index_file(&mut files, &m[2]);
                    if !files[index].cases.iter().any(|c| c.name == m[3]) {
                        files[index].cases.push(TestCase {
                            name: m[3].into(),
                            status: "fail".into(),
                            message: m.get(4).map_or("", |m| m.as_str()).into(),
                            ..TestCase::default()
                        });
                    }
                }
            }
            _ => {
                if let Some(m) = case.captures(line) {
                    let index = index_file(&mut files, &m[1]);
                    files[index].cases.push(TestCase {
                        name: m[2].into(),
                        status: status(&m[3]),
                        ..TestCase::default()
                    });
                } else if let Some(m) = progress.captures(line) {
                    let index = index_file(&mut files, &m[1]);
                    files[index].tests += m[2].len() as u64;
                }
            }
        }
    }
    if !confirmed {
        return None;
    }
    for file in &mut files {
        for case in &mut file.cases {
            if case.status == "fail"
                && let Some(lines) = blocks.get(&case.name.replace("::", "."))
            {
                let end = lines
                    .iter()
                    .rposition(|line| location.is_match(line))
                    .unwrap_or(lines.len());
                if end < lines.len() {
                    case.location = location.captures(&lines[end]).unwrap()[1].into();
                }
                case.message = message(&lines[..end]);
            }
        }
    }
    facts("pytest", files, Some(totals))
}

fn parse_js(output: &str, vitest: bool) -> Option<TestFacts> {
    let jest_file = re(r"^\s*(PASS|FAIL)\s+(\S+)");
    let jest_case = re(r"^(\s+)([✓✕○✎√×])\s+(.+?)(?: \((\d+) ms\))?$");
    let jest_block = re(r"^\s+● (.+)$");
    let jest_summary = re(r"^Tests:\s+(.*\d+ total)");
    let jest_location = re(r"at (?:.* \()?([^()\s]+:\d+:\d+)\)?$");
    let vi_file = re(r"^\s*([✓❯×↓])\s+(\S+)\s+\((\d+) tests?(?:\s*\|[^)]*)?\)");
    let vi_case = re(r"^\s+([✓×↓])\s+(.+?)(?:\s+(\d+)ms)?$");
    let vi_block = re(r"^\s*FAIL\s+(\S+) > (.+)$");
    let vi_location = re(r"^\s*❯ (\S+:\d+:\d+)$");
    let vi_summary = re(r"^\s+Tests\s+(.*)\((\d+)\)\s*$");
    let (mut files, mut current, mut active, mut blocks, mut totals, mut confirmed, mut describes) = (
        Vec::new(),
        None,
        String::new(),
        BTreeMap::<String, Vec<String>>::new(),
        TestTotals::default(),
        false,
        Vec::<(usize, String)>::new(),
    );
    for line in output.lines() {
        let summary = if vitest {
            vi_summary.captures(line)
        } else {
            jest_summary.captures(line)
        };
        if let Some(m) = summary {
            confirmed = true;
            current = None;
            active.clear();
            totals = js_totals(&m[1], if vitest { number(&m[2]) } else { 0 });
            continue;
        }
        if vitest {
            if let Some(m) = vi_file.captures(line) {
                let index = index_file(&mut files, &m[2]);
                files[index].tests = number(&m[3]);
                current = Some(index);
                continue;
            }
            if let Some(m) = vi_block.captures(line) {
                current = None;
                active = format!("{} > {}", &m[1], &m[2]);
                continue;
            }
            if line.starts_with('⎯') {
                active.clear();
                continue;
            }
        } else {
            if let Some(m) = jest_file.captures(line) {
                current = Some(index_file(&mut files, m[2].trim_start_matches("./")));
                describes.clear();
                active.clear();
                continue;
            }
            if let Some(m) = jest_block.captures(line) {
                active = m[1].into();
                continue;
            }
        }
        if !active.is_empty() {
            blocks.entry(active.clone()).or_default().push(line.into());
            continue;
        }
        let Some(index) = current else {
            continue;
        };
        if vitest {
            if let Some(m) = vi_case.captures(line) {
                files[index].cases.push(TestCase {
                    name: m[2].into(),
                    status: status(&m[1]),
                    duration_ms: m
                        .get(3)
                        .map_or(0, |m| i64::try_from(number(m.as_str())).unwrap_or(i64::MAX)),
                    ..TestCase::default()
                });
            }
        } else {
            jest_line(line, &jest_case, &mut describes, &mut files[index]);
        }
    }
    if !confirmed {
        return None;
    }
    explain_js(
        &mut files,
        &blocks,
        if vitest { &vi_location } else { &jest_location },
        vitest,
    );
    facts(if vitest { "vitest" } else { "jest" }, files, Some(totals))
}

fn explain_js(
    files: &mut [TestFile],
    blocks: &BTreeMap<String, Vec<String>>,
    location: &Regex,
    vitest: bool,
) {
    for file in files {
        for case in &mut file.cases {
            if case.status != "fail" {
                continue;
            }
            if let Some(lines) = blocks
                .get(&format!("{} > {}", file.file, case.name))
                .or_else(|| blocks.get(&case.name))
            {
                let mut end = lines.len();
                for (index, line) in lines.iter().enumerate() {
                    if let Some(m) = location.captures(line)
                        && !m[1].contains("node_modules")
                    {
                        case.location = m[1].into();
                        if vitest {
                            end = index;
                        }
                        break;
                    }
                }
                case.message = message(&lines[..end]);
            }
        }
    }
}

fn jest_line(
    line: &str,
    jest_case: &Regex,
    describes: &mut Vec<(usize, String)>,
    file: &mut TestFile,
) {
    if let Some(m) = jest_case.captures(line) {
        let indent = m[1].len();
        while describes
            .last()
            .is_some_and(|(previous, _)| *previous >= indent)
        {
            describes.pop();
        }
        let mut name = describes
            .iter()
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>();
        name.push(
            m[3].trim_start_matches("skipped ")
                .trim_start_matches("todo "),
        );
        file.cases.push(TestCase {
            name: name.join(" › "),
            status: status(&m[2]),
            duration_ms: m
                .get(4)
                .map_or(0, |m| i64::try_from(number(m.as_str())).unwrap_or(i64::MAX)),
            ..TestCase::default()
        });
    } else if !line.trim().is_empty() {
        let indent = line.len() - line.trim_start_matches(' ').len();
        while describes
            .last()
            .is_some_and(|(previous, _)| *previous >= indent)
        {
            describes.pop();
        }
        describes.push((indent, line.trim().into()));
    }
}

fn js_totals(text: &str, total: u64) -> TestTotals {
    let count = re(r"(\d+) (failed|skipped|todo|total)");
    let mut totals = TestTotals {
        tests: total,
        ..TestTotals::default()
    };
    for m in count.captures_iter(text) {
        let count = number(&m[1]);
        match &m[2] {
            "failed" => totals.failed += count,
            "skipped" | "todo" => totals.skipped += count,
            "total" => totals.tests = count,
            _ => {}
        }
    }
    totals
}
