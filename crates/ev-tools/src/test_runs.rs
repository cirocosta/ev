//! Conservative recognition of completed test output. Incomplete evidence has no facts.
use crate::cut;
use ev_protocol::{TestCase, TestFacts, TestFile, TestTotals};
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static test-output expression")
}

// Shell summaries reuse fixed patterns; compiling them per completed command
// costs more than reading most reports. Each literal owns its lazy cache.
macro_rules! cached_re {
    ($pattern:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| re($pattern));
        &*RE
    }};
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
/// What a runner printed for one failure, in the order it printed them.
struct Block {
    file: String,
    title: String,
    /// Shared by the tests that failed alike: a long traceback under many
    /// headings is kept once.
    lines: Rc<Vec<String>>,
}
/// Takes the first block that fits, so that tests of one name get one each.
fn take_block(blocks: &mut Vec<Block>, fits: impl Fn(&Block) -> bool) -> Option<Block> {
    let at = blocks.iter().position(fits)?;
    Some(blocks.remove(at))
}
fn number(text: &str) -> u64 {
    text.parse().unwrap_or(0)
}
fn status(text: &str) -> String {
    match text {
        "PASS" | "pass" | "ok" | "PASSED" | "XPASS" | "✓" | "√" => "pass",
        "SKIP" | "skip" | "ignored" | "SKIPPED" | "XFAIL" | "○" | "✎" | "↓" | "□" => "skip",
        _ => "fail",
    }
    .into()
}

fn parse_cargo(output: &str) -> Option<TestFacts> {
    let binary = cached_re!(r"^\s+Running (?:unittests )?(\S+)");
    let doc = cached_re!(r"^\s+Doc-tests (\S+)");
    let running = cached_re!(r"^running \d+ tests?$");
    let case = cached_re!(r"^test (.+) \.\.\. (ok|FAILED|ignored)");
    let stdout = cached_re!(r"^---- (.+) stdout ----$");
    let result =
        cached_re!(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;");
    let panic =
        cached_re!(r"(?:panicked|did not panic as expected) at (?:'.*', )?([^\s:']+:\d+:\d+)");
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
                    // a test's line may add its mode, as in "- should panic".
                    let output = blocks.get(&case.name).or_else(|| {
                        let (name, _mode) = case.name.rsplit_once(" - ")?;
                        blocks.get(name)
                    });
                    for line in output.into_iter().flatten() {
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

/// The tests without subtests, and those that failed though no subtest did.
fn leaves(cases: &[TestCase]) -> Vec<TestCase> {
    let mut names: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    names.sort_unstable();
    let mut failed: Vec<&str> = cases
        .iter()
        .filter(|case| case.status == "fail")
        .map(|case| case.name.as_str())
        .collect();
    failed.sort_unstable();
    // in order, the names under a test follow each other from "test/" on.
    let any_under = |names: &[&str], prefix: &str| {
        let first = names.partition_point(|name| *name < prefix);
        names
            .get(first)
            .is_some_and(|name| name.starts_with(prefix))
    };
    let mut prefix = String::new();
    cases
        .iter()
        .filter(|case| {
            prefix.clear();
            prefix.push_str(&case.name);
            prefix.push('/');
            !any_under(&names, &prefix) || (case.status == "fail" && !any_under(&failed, &prefix))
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
        let location = cached_re!(r"([\w.\-/]+_test\.go:\d+)");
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
/// How far a test of `go test -v` got since its last `=== RUN`.
enum GoRun {
    Running,
    /// Its result, at this index, came inside a line. That may be the test's
    /// own words, so a later one replaces it.
    Inside(usize),
    Ended,
}
/// The results of one package's tests.
#[derive(Default)]
struct GoCases {
    cases: Vec<TestCase>,
    runs: BTreeMap<String, GoRun>,
}
impl GoCases {
    fn run(&mut self, name: &str) {
        self.runs.insert(name.into(), GoRun::Running);
    }

    /// Whether a result inside a line can be that of the test `name`.
    fn awaits(&self, name: &str) -> bool {
        matches!(self.runs.get(name), Some(GoRun::Running | GoRun::Inside(_)))
    }

    /// None if nothing tells which of a run's results is real and which was
    /// printed. `current` is the test that ev saw start or go on last.
    fn end(&mut self, case: TestCase, inside: bool, current: &str) -> Option<()> {
        let name = case.name.clone();
        let own = current.split('/').next() == name.split('/').next();
        let at = match self.runs.get(&name) {
            Some(GoRun::Inside(at)) if own || self.cases[*at].status == case.status => {
                self.cases[*at] = case;
                *at
            }
            Some(GoRun::Inside(_) | GoRun::Ended) => return None,
            Some(GoRun::Running) | None => {
                self.cases.push(case);
                self.cases.len() - 1
            }
        };
        let run = if inside {
            GoRun::Inside(at)
        } else {
            GoRun::Ended
        };
        self.runs.insert(name, run);
        Some(())
    }
}
fn parse_go(output: &str) -> Option<TestFacts> {
    let frame = cached_re!(r"^=== (RUN|CONT|NAME|PAUSE)\s+(\S+)");
    let result = cached_re!(r"^\s*--- (PASS|FAIL|SKIP): (\S+) \((\d+(?:\.\d+)?)s\)");
    // a test that prints no last line end has its result on the same line.
    let glued = cached_re!(r"--- (PASS|FAIL|SKIP): (\S+) \((\d+(?:\.\d+)?)s\)$");
    let package = cached_re!(r"^(ok|FAIL)\s+(\S+)\s");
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
    let (mut current, mut go, mut panicked, mut framed) = (
        String::new(),
        GoCases::default(),
        Vec::<String>::new(),
        false,
    );
    for line in output.lines() {
        if let Some(m) = frame.captures(line) {
            framed = true;
            current = m[2].into();
            if &m[1] == "RUN" {
                go.run(&current);
            }
            continue;
        }
        let whole = result.captures(line);
        let inside = whole.is_none();
        if let Some(m) = whole.or_else(|| glued.captures(line).filter(|m| go.awaits(&m[2]))) {
            let log = logs.get(&m[2]).map(Vec::as_slice).unwrap_or_default();
            let seconds = m[3].parse().unwrap_or(0.0);
            go.end(go_case(&m[2], &m[1], seconds, log), inside, &current)?;
            // a test may go on after words that look like its result.
            if !inside {
                current.clear();
                continue;
            }
        }
        if let Some(m) = package.captures(line) {
            if !panicked.is_empty() {
                let failed = go.cases.iter_mut().rev().find(|c| c.status == "fail")?;
                let described = go_case(&failed.name, "fail", 0.0, &panicked);
                failed.message = described.message;
                failed.location = described.location;
            }
            let cases = leaves(&std::mem::take(&mut go).cases);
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
    if !framed || !go.cases.is_empty() || !current.is_empty() {
        return None;
    }
    facts("go", files, None)
}

fn parse_pytest(output: &str) -> Option<TestFacts> {
    let case = cached_re!(r"^(\S+?\.py)::(\S.*?) (PASSED|FAILED|SKIPPED|ERROR|XFAIL|XPASS)\b");
    let progress = cached_re!(r"^(?:(\S+\.py) )?([.FEsxX]+)\s*(\[\s*\d+%\])?$");
    let section = cached_re!(r"^=+ (.+?) =+$");
    let block = cached_re!(r"^_+ (.+?) _+$");
    let summary = cached_re!(r"^(FAILED|ERROR) (\S+?\.py)::(.+)$");
    let count = cached_re!(r"(\d+) (passed|failed|skipped|errors?|xfailed|xpassed)");
    let location = cached_re!(r"^(\S+\.py:\d+): ");
    let (mut files, mut active, mut heading, mut blocks, mut totals, mut confirmed) = (
        Vec::new(),
        false,
        String::new(),
        Vec::<Block>::new(),
        TestTotals::default(),
        false,
    );
    // the file whose progress may go on: a long one takes several lines.
    let mut reporting = None;
    for line in output.lines() {
        let continues = reporting.take();
        if let Some(m) = section.captures(line) {
            heading = m[1].into();
            active = false;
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
                    active = true;
                    blocks.push(Block {
                        file: String::new(),
                        title: m[1]
                            .trim_start_matches("ERROR at setup of ")
                            .trim_start_matches("ERROR at teardown of ")
                            .into(),
                        lines: Rc::default(),
                    });
                } else if let Some(block) = blocks.last_mut().filter(|_| active) {
                    Rc::make_mut(&mut block.lines).push(line.into());
                }
            }
            "short test summary info" => {
                if let Some(m) = summary.captures(line) {
                    let index = index_file(&mut files, &m[2]);
                    let (name, reason) = pytest_summary(&m[3], &blocks);
                    if !files[index].cases.iter().any(|c| c.name == name) {
                        files[index].cases.push(TestCase {
                            name: name.into(),
                            status: "fail".into(),
                            message: reason.into(),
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
                    reporting = m
                        .get(1)
                        .map(|file| index_file(&mut files, file.as_str()))
                        .or(continues);
                    if let Some(index) = reporting {
                        files[index].tests += m[2].len() as u64;
                    }
                }
            }
        }
    }
    if !confirmed {
        return None;
    }
    explain_pytest(&mut files, blocks, location);
    facts("pytest", files, Some(totals))
}

fn explain_pytest(files: &mut [TestFile], mut blocks: Vec<Block>, location: &Regex) {
    for file in files {
        let here = format!("{}:", file.file);
        for case in &mut file.cases {
            if case.status != "fail" {
                continue;
            }
            // a block names no file, but its traceback usually does.
            let title = case.name.replace("::", ".");
            let Some(Block { lines, .. }) = take_block(&mut blocks, |block| {
                block.title == title && block.lines.iter().any(|line| line.starts_with(&here))
            })
            .or_else(|| take_block(&mut blocks, |block| block.title == title)) else {
                continue;
            };
            let mut end = lines.len();
            if let Some(last) = lines.iter().rposition(|line| location.is_match(line)) {
                let place = location.captures(&lines[last]).unwrap();
                case.location = place[1].into();
                // a short traceback goes on after each location.
                if !lines[last][place[0].len()..].starts_with("in ") {
                    end = last;
                }
            }
            case.message = message(&lines[..end]);
        }
    }
}

/// The name and reason of a line in pytest's summary. A parameter may hold
/// the " - " that parts them, so the name is one that has output, if any.
fn pytest_summary<'a>(text: &'a str, blocks: &[Block]) -> (&'a str, &'a str) {
    let known = |name: &str| {
        let title = name.replace("::", ".");
        blocks.iter().any(|block| block.title == title)
    };
    if known(text) {
        return (text, "");
    }
    text.match_indices(" - ")
        .map(|(at, dash)| (&text[..at], &text[at + dash.len()..]))
        .find(|(name, _)| known(name))
        .or_else(|| text.split_once(" - "))
        .unwrap_or((text, ""))
}

fn parse_js(output: &str, vitest: bool) -> Option<TestFacts> {
    let jest_file = cached_re!(r"^\s*(PASS|FAIL)\s+(\S+)");
    let jest_case = cached_re!(r"^(\s+)([✓✕○✎√×])\s+(.+?)(?: \((\d+) ms\))?$");
    let jest_block = cached_re!(r"^\s+● (.+)$");
    let jest_summary = cached_re!(r"^Tests:\s+(.*\d+ total)");
    let jest_location = cached_re!(r"at (?:.* \()?([^()\s]+:\d+:\d+)\)?$");
    let vi_file = cached_re!(r"^\s*([✓❯×↓])\s+(\S+)\s+\((\d+) tests?(?:\s*\|[^)]*)?\)");
    let vi_block = cached_re!(r"^\s*FAIL\s+(\S+) > (.+)$");
    let vi_location = cached_re!(r"^\s*❯ (\S+:\d+:\d+)$");
    let vi_summary = cached_re!(r"^\s+Tests\s+(.*)\((\d+)\)\s*$");
    let (mut files, mut current, mut file, mut active, mut blocks, mut totals, mut confirmed) = (
        Vec::new(),
        None,
        String::new(),
        false,
        Vec::<Block>::new(),
        TestTotals::default(),
        false,
    );
    let mut describes = Vec::<(usize, String)>::new();
    let mut tree = VitestTree::default();
    for line in output.lines() {
        let summary = if vitest {
            vi_summary.captures(line)
        } else {
            jest_summary.captures(line)
        };
        if let Some(m) = summary {
            confirmed = true;
            current = None;
            active = false;
            totals = js_totals(&m[1], if vitest { number(&m[2]) } else { 0 });
            continue;
        }
        if vitest {
            if let Some(m) = vi_file.captures(line) {
                let index = index_file(&mut files, &m[2]);
                files[index].tests = number(&m[3]);
                current = Some(index);
                tree = VitestTree::default();
                continue;
            }
            if let Some(m) = vi_block.captures(line) {
                current = None;
                active = true;
                blocks.push(Block {
                    file: m[1].into(),
                    title: m[2].into(),
                    lines: Rc::default(),
                });
                continue;
            }
            if line.starts_with('⎯') {
                active = false;
                continue;
            }
        } else {
            if let Some(m) = jest_file.captures(line) {
                file = m[2].trim_start_matches("./").into();
                current = Some(index_file(&mut files, &file));
                describes.clear();
                active = false;
                continue;
            }
            if let Some(m) = jest_block.captures(line) {
                current = None;
                active = true;
                blocks.push(Block {
                    file: file.clone(),
                    title: m[1].into(),
                    lines: Rc::default(),
                });
                continue;
            }
            // a failure's lines are indented further than what follows it.
            if !line.trim().is_empty() && !line.starts_with("    ") {
                active = false;
            }
        }
        if let Some(block) = blocks.last_mut().filter(|_| active) {
            Rc::make_mut(&mut block.lines).push(line.into());
            continue;
        }
        let Some(index) = current else {
            continue;
        };
        if vitest {
            tree.line(line, &mut files[index]);
        } else {
            jest_line(line, jest_case, &mut describes, &mut files[index]);
        }
    }
    if !confirmed {
        return None;
    }
    explain_js(
        &mut files,
        blocks,
        if vitest { vi_location } else { jest_location },
        vitest,
    );
    facts(if vitest { "vitest" } else { "jest" }, files, Some(totals))
}

fn explain_js(files: &mut [TestFile], mut blocks: Vec<Block>, location: &Regex, vitest: bool) {
    // tests that failed alike have their headings above one error.
    for at in (1..blocks.len()).rev() {
        if blocks[at - 1].lines.is_empty() {
            blocks[at - 1].lines = Rc::clone(&blocks[at].lines);
        }
    }
    for file in files {
        for case in &mut file.cases {
            if case.status != "fail" {
                continue;
            }
            let Some(block) = take_block(&mut blocks, |block| {
                block.file == file.file && block.title == case.name
            })
            .or_else(|| {
                // Vitest 4 leaves the groups out of a test's line.
                let inner = format!(" > {}", case.name);
                take_block(&mut blocks, |block| {
                    vitest && block.file == file.file && block.title.ends_with(&inner)
                })
            }) else {
                continue;
            };
            case.name = block.title;
            let mut end = block.lines.len();
            for (index, line) in block.lines.iter().enumerate() {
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
            case.message = message(&block.lines[..end]);
        }
    }
}

static VITEST_ROW: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(\s+)([✓❯×↓□])\s+(.+?)(?:\s+(\d+)ms)?$"));
static VITEST_COUNT: LazyLock<Regex> = LazyLock::new(|| re(r" \(\d+\)$"));

/// The rows under a file in Vitest's output. Vitest 5 has one for each
/// group, "name (tests)", and its tests are indented further.
#[derive(Default)]
struct VitestTree {
    /// The indentation and the full name of each group around the next row.
    groups: Vec<(usize, String)>,
    /// The indentation of the last test, if its row may be a group's.
    maybe_group: Option<usize>,
}
impl VitestTree {
    fn line(&mut self, line: &str, file: &mut TestFile) {
        let Some(m) = VITEST_ROW.captures(line) else {
            return;
        };
        let indent = m[1].len();
        if let Some(outer) = self.maybe_group.take_if(|outer| *outer < indent)
            && let Some(group) = file.cases.pop()
        {
            self.group(outer, &group.name);
        }
        close_groups(&mut self.groups, indent);
        let name = match self.groups.last() {
            Some((_, group)) => format!("{group} > {}", &m[3]),
            None => m[3].into(),
        };
        self.maybe_group = None;
        if &m[2] == "❯" {
            self.group(indent, &name);
            return;
        }
        // a group's row has a count and no time.
        if m.get(4).is_none() && VITEST_COUNT.is_match(&name) {
            self.maybe_group = Some(indent);
        }
        file.cases.push(TestCase {
            name,
            status: status(&m[2]),
            duration_ms: m
                .get(4)
                .map_or(0, |m| i64::try_from(number(m.as_str())).unwrap_or(i64::MAX)),
            ..TestCase::default()
        });
    }

    fn group(&mut self, indent: usize, name: &str) {
        self.groups
            .push((indent, VITEST_COUNT.replace(name, "").into_owned()));
    }
}

fn close_groups(groups: &mut Vec<(usize, String)>, indent: usize) {
    while groups.last().is_some_and(|(outer, _)| *outer >= indent) {
        groups.pop();
    }
}

fn jest_line(
    line: &str,
    jest_case: &Regex,
    describes: &mut Vec<(usize, String)>,
    file: &mut TestFile,
) {
    if let Some(m) = jest_case.captures(line) {
        close_groups(describes, m[1].len());
        let mut name = describes
            .iter()
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>();
        let mode = match &m[2] {
            "○" => "skipped ",
            "✎" => "todo ",
            _ => "",
        };
        name.push(m[3].strip_prefix(mode).unwrap_or(&m[3]));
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
        close_groups(describes, indent);
        describes.push((indent, line.trim().into()));
    }
}

fn js_totals(text: &str, total: u64) -> TestTotals {
    let count = cached_re!(r"(\d+) (failed|skipped|todo|total)");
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
