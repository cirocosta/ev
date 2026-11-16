//! Shell calls as the window paints them: the structural preview of a
//! script on the call's line, and a process the viewer never polls
//! (`docs/ev-view/feed.md`, "Shell output").

use crate::common;

use common::Rig;
use common::events::Journal;
use common::rest::assert_rests;
use common::screen::{painted, rows_where};
use ev_live::RowBody;
use serde_json::json;

/// One finished turn of a `shell` call for each script, each the start
/// of a process that exited 0.
fn scripts(scripts: &[&str]) -> String {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": "go", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "go", "input": "i1"}),
    );
    for (n, script) in scripts.iter().enumerate() {
        j.call(
            1,
            &format!("c{n}"),
            "shell",
            json!({"action": "run", "command": script}),
            json!({"text": "{\"exit_code\":0,\"output\":\"ok\\n\"}",
                "facts": {"shell": {"id": format!("sh{n}"), "exit_code": 0, "output_lines": 1}}}),
        );
    }
    j.push(3, "message", json!({"role": "assistant", "text": "done"}));
    j.push(4, "turn.end", json!({"id": "t1", "status": "done"}));
    j.text()
}

#[test]
fn a_shell_calls_line_previews_its_script_as_the_product_does() {
    let long = format!("echo {}", "x".repeat(40));
    let cases: Vec<(String, &str)> = vec![
        // setup is not the preview; with nothing else the first line stays
        (
            "set -e\ncargo fmt --check\ncargo test -p ev-session".into(),
            "cargo fmt --check; cargo test -p ev-session",
        ),
        ("set -euo pipefail".into(), "set -euo pipefail"),
        // operators and pipelines stay; a trailing & ends its statement
        ("cargo fmt && cargo test".into(), "cargo fmt && cargo test"),
        (
            "true ||\n  cargo test |\n  head -20".into(),
            "true || cargo test | head -20",
        ),
        ("sleep 1 &\ncargo test".into(), "sleep 1 & cargo test"),
        // a loop, a conditional and a function show their header
        (
            "for f in *.rs; do echo \"$f\"; done\ncargo test".into(),
            "for f in *.rs; do \u{2026}; cargo test",
        ),
        (
            "if true; then echo yes; else echo no; fi".into(),
            "if true; then \u{2026}",
        ),
        ("f() {\n  echo body\n}\nf".into(), "f() { \u{2026} }; f"),
        // a heredoc shows its command; embedded python says so
        (
            "cat <<'EOF' > out\nrm -rf /\nEOF\necho after".into(),
            "cat <<'EOF' > out; echo after",
        ),
        (
            "python3 -u -B - <<'PY'\nprint('hi')\nPY".into(),
            "python3 -u -B \u{b7} embedded script",
        ),
        // long assignments before a command are counted
        (
            "LONG_ENVIRONMENT=literal cargo test --all".into(),
            "env(1) \u{b7} cargo test --all",
        ),
        // more statements are counted, never cut
        (
            "echo a\necho b\necho c\necho d\necho e".into(),
            "echo a; echo b; echo c \u{b7} +2 more",
        ),
        // a form the preview cannot read keeps its first line and says
        // how many follow
        (
            "for f in a b\ndo echo \"$f\"; done".into(),
            "for f in a b \u{b7} +1 lines",
        ),
        ("echo \"unterminated".into(), "echo \"unterminated"),
        (
            "true && # why\n  echo next\ncargo test".into(),
            "true && # why \u{b7} +2 lines",
        ),
        (
            format!("python3 - <<'PY'\n{}\nPY", "x".repeat(16 * 1024)),
            "python3 - <<'PY' \u{b7} +2 lines",
        ),
    ];
    let texts: Vec<&str> = cases.iter().map(|(s, _)| s.as_str()).collect();
    let mut rig = Rig::with_journal(&scripts(&texts));
    let calls = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)));
    assert_eq!(calls.len(), cases.len());
    let mut wrong = Vec::new();
    for ((_, id), (script, want)) in calls.into_iter().zip(&cases) {
        let row = painted(&mut rig, id);
        let verb = row.text("Ran").expect("the verb").x;
        // the hint: the first text right of the verb
        let hint = row
            .texts
            .iter()
            .filter(|t| t.x > verb)
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .map(|t| t.text.clone())
            .unwrap_or_default();
        if hint != *want {
            let head: String = script.chars().take(40).collect();
            wrong.push(format!("{head:?}: painted {hint:?}, want {want:?}"));
        }
    }
    // the count of a cut body stays whole
    let mut rig = Rig::with_journal(&scripts(&[&[long.as_str(); 4].join("\n")]));
    let id = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)))[0].1;
    let row = painted(&mut rig, id);
    if !row.has(" \u{b7} +1 more") {
        wrong.push(format!("a cut body lost its count: {}", row.line()));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// The first twelve events of `continuous-shell`: a process started and
/// polled twice, still running when the turn ended.
fn running_process() -> (String, String) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let all = std::fs::read_to_string(format!("{dir}/continuous-shell.jsonl")).expect("fixture");
    let lines: Vec<&str> = all.lines().collect();
    (lines[..12].join("\n"), lines[12..].join("\n"))
}

#[test]
fn the_viewer_never_polls_a_process_and_output_comes_when_the_model_checks() {
    let (first, rest) = running_process();
    let (mut rig, bus) = Rig::with_bus(&first);
    let call = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Tool(t) if t.process.is_some()),
    )[0]
    .1;
    let before = painted(&mut rig, call);
    assert!(
        before.has("Running when last observed"),
        "{}",
        before.line()
    );
    // a minute passes: nothing is asked of the server, nothing is drawn
    assert_rests(&mut rig, "a running process on screen");
    rig.script.advance(std::time::Duration::from_secs(60));
    assert_rests(&mut rig, "a minute later");
    assert_eq!(bus.sent(), Vec::new(), "no command, no poll");
    assert_eq!(painted(&mut rig, call).line(), before.line());
    // the model checks again in the next turn: the same surface says so
    bus.append(&rest);
    rig.settle("the later reports", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().events >= 20)
    });
    let after = painted(&mut rig, call);
    assert!(
        !after.has("Running when last observed"),
        "the later report moved it on: {}",
        after.line()
    );
}
