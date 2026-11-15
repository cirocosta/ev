//! The structural preview of a shell script: the cases of the old
//! viewer's preview, as tables of a script and the preview it must give
//! (`None` where the script keeps its first line).

use ev_live::row::internals::{shell_preview, shell_title};

const WIDTH: usize = 96;

fn shown(script: &str) -> String {
    shell_preview(script).unwrap_or_else(|| panic!("a faithful preview of {script:?}"))
}

/// Every `(script, preview)` of `cases` must hold.
fn table(cases: &[(&str, Option<&str>)]) {
    for (script, expected) in cases {
        assert_eq!(
            shell_preview(script).as_deref(),
            *expected,
            "the preview of {script:?}"
        );
    }
}

#[test]
fn setup_statements_are_skipped_only_when_narrow_and_literal() {
    table(&[
        (
            "set -e\ncargo fmt --check\ncargo test -p ev-session",
            Some("cargo fmt --check; cargo test -p ev-session"),
        ),
        ("set -eu -o pipefail\ncargo test", Some("cargo test")),
        // no substantive statement remains: the caller keeps the first line.
        ("set -euo pipefail", None),
        ("set -e\n", None),
        // operands, quirks, redirects, negation and lists stay visible.
        (
            "set -- dangerous; echo next",
            Some("set -- dangerous; echo next"),
        ),
        ("set -e > file", Some("set -e > file")),
        ("! set -e", Some("! set -e")),
        ("set \"-e\"\ncargo test", Some("set \"-e\"; cargo test")),
        (
            "set -o noglob\ncargo test",
            Some("set -o noglob; cargo test"),
        ),
        ("set -eu --\ncargo test", Some("set -eu --; cargo test")),
        ("set -e && cargo test", Some("set -e && cargo test")),
        // a background `set` is an operation.
        ("set -e &\ncargo test", Some("set -e & cargo test")),
    ]);
}

#[test]
fn operators_and_terminators_survive_the_outline() {
    table(&[
        ("cargo fmt && cargo test", Some("cargo fmt && cargo test")),
        ("rg needle src | head -20", Some("rg needle src | head -20")),
        (
            "true ||\n  cargo test |\n  head -20",
            Some("true || cargo test | head -20"),
        ),
        // a background `&` ends its statement: the next one follows with a space.
        ("echo one & echo two", Some("echo one & echo two")),
        ("sleep 1 &\ncargo test", Some("sleep 1 & cargo test")),
        ("cargo test \\\n  --all", Some("cargo test   --all")),
    ]);
}

#[test]
fn line_continuations_preserve_argument_boundaries() {
    table(&[
        ("printf '%s' foo\\\nbar", Some("printf '%s' foobar")),
        ("printf '%s' foo\\\n bar", Some("printf '%s' foo bar")),
        ("printf '%s' foo\\\n\\ bar", Some("printf '%s' foo\\ bar")),
        ("printf '%s' foo\\ \\\n bar", Some("printf '%s' foo\\  bar")),
        ("printf '%s' foo \\\nbar", Some("printf '%s' foo bar")),
        ("printf '%s' foo \\\n  bar", Some("printf '%s' foo   bar")),
    ]);
}

#[test]
fn compound_forms_keep_a_recognizable_header() {
    table(&[
        (
            "for f in *.rs; do echo \"$f\"; done\ncargo test",
            Some("for f in *.rs; do \u{2026}; cargo test"),
        ),
        (
            "if true; then echo yes; else echo no; fi",
            Some("if true; then \u{2026}"),
        ),
        (
            "while read line; do\n  echo \"$line\"\ndone",
            Some("while read line; do \u{2026}"),
        ),
        ("f() {\n  echo body\n}\nf", Some("f() { \u{2026} }; f")),
        ("{\n echo grouped\n}", Some("{ \u{2026} }")),
    ]);
}

#[test]
fn heredocs_preview_the_invoking_command_only() {
    table(&[
        (
            "cat <<'EOF' > out\nrm -rf /\nEOF\necho after",
            Some("cat <<'EOF' > out; echo after"),
        ),
        (
            "python3 - <<'PY'\nprint('hi')\nPY",
            Some("python3 \u{b7} embedded script"),
        ),
        (
            "cat <<'EOF' | grep x\nrm -rf /\nEOF",
            Some("cat <<'EOF' | grep x"),
        ),
    ]);
}

#[test]
fn embedded_python_has_narrow_literal_boundaries() {
    let embedded = |flags: &str| format!("{flags} \u{b7} embedded script");
    table(&[
        (
            "python -u -B - <<\"PY\"\nx\nPY",
            Some(&embedded("python -u -B")),
        ),
        (
            "python3\t-u\t-B - <<'PY'\nx\nPY",
            Some(&embedded("python3 -u -B")),
        ),
        (
            "set -e\npython3 - <<'PY'\nx\nPY",
            Some(&embedded("python3")),
        ),
    ]);
    // anything else keeps the usual structural preview.
    table(&[
        (
            "python3 - <<PY\n$(echo x) `date`\nPY",
            Some("python3 - <<PY"),
        ),
        (
            "python3 -c 'print(1)' <<'PY'\nx\nPY",
            Some("python3 -c 'print(1)' <<'PY'"),
        ),
        (
            "python3 -m mod <<'PY'\nx\nPY",
            Some("python3 -m mod <<'PY'"),
        ),
        (
            "python3 file.py <<'PY'\nx\nPY",
            Some("python3 file.py <<'PY'"),
        ),
        (
            "python3 -X dev - <<'PY'\nx\nPY",
            Some("python3 -X dev - <<'PY'"),
        ),
        ("python3 - <<'PY' arg\nx\nPY", Some("python3 - <<'PY' arg")),
        (
            "python3 - <<'PY' | cat\nx\nPY",
            Some("python3 - <<'PY' | cat"),
        ),
        (
            "python3 - <<'PY' && echo x\nx\nPY",
            Some("python3 - <<'PY' && echo x"),
        ),
        (
            "python3 - <<'PY' >out\nx\nPY",
            Some("python3 - <<'PY' >out"),
        ),
        (
            "python3 - <<'PY' <input\nx\nPY",
            Some("python3 - <<'PY' <input"),
        ),
        (
            "<input python3 - <<'PY'\nx\nPY",
            Some("<input python3 - <<'PY'"),
        ),
        ("python3 - 2<<'PY'\nx\nPY", Some("python3 - 2<<'PY'")),
        ("A=1 python3 - <<'PY'\nx\nPY", Some("A=1 python3 - <<'PY'")),
        (
            "$(echo python3) - <<'PY'\nx\nPY",
            Some("$(echo python3) - <<'PY'"),
        ),
        (
            "python3 - <<'PY'\nx\nPY\necho x",
            Some("python3 - <<'PY'; echo x"),
        ),
        ("cat <<'PY'\nx\nPY", Some("cat <<'PY'")),
        // not a faithful preview at all.
        ("python3 - <<'PY' ; echo x\nx\nPY", None),
        ("python3 - <<'PY' &\nx\nPY", None),
        ("python3 - <<'A' <<'B'\nx\nA\ny\nB", None),
        ("python3 - <<'PY'\nx", None),
    ]);
    // over 16 KiB.
    assert_eq!(
        shell_preview(&format!("python3 - <<'PY'\n{}\nPY", "x".repeat(16 * 1024))),
        None
    );
}

#[test]
fn embedded_python_rejects_escaped_option_separators() {
    for space in ['\t', '\x0b', '\x0c'] {
        for (script, expected) in [
            (
                format!("python3\\{space}-u - <<'PY'\nx\nPY"),
                "python3\\ -u - <<'PY'",
            ),
            (
                format!("python3 -u\\{space}-B - <<'PY'\nx\nPY"),
                "python3 -u\\ -B - <<'PY'",
            ),
        ] {
            assert_eq!(
                shell_preview(&script).as_deref(),
                Some(expected),
                "escaped whitespace keeps the structural source: {script:?}"
            );
        }
    }
}

#[test]
fn long_literal_environment_prefixes_reveal_the_command() {
    let short = format!("A={} cargo test", "x".repeat(21));
    let long = format!("A={} cargo test", "x".repeat(22));
    let wide = format!("A={} cargo test", "\u{e9}".repeat(22));
    table(&[
        (
            "LONG_ENVIRONMENT=literal cargo test --all",
            Some("env(1) \u{b7} cargo test --all"),
        ),
        (&short, Some(&short)),
        (&long, Some("env(1) \u{b7} cargo test")),
        (&wide, Some("env(1) \u{b7} cargo test")),
        (
            "A='literal quoted value' A= EMPTY= cargo test",
            Some("env(3) \u{b7} cargo test"),
        ),
        (
            "A=\"literal quoted value\" cargo test",
            Some("env(1) \u{b7} cargo test"),
        ),
        ("GOOS=linux cargo test", Some("GOOS=linux cargo test")),
        (
            "LONG_ENVIRONMENT=literal cargo \\\n  test --all",
            Some("env(1) \u{b7} cargo   test --all"),
        ),
    ]);
    let text = shown(&format!(
        "LONG_ENVIRONMENT=literal cargo test {}",
        "\u{e9}".repeat(100)
    ));
    assert!(text.starts_with("env(1) \u{b7} cargo test "));
    assert!(text.ends_with(" \u{2026}"));
    assert_eq!(text.chars().count(), WIDTH);
}

#[test]
fn environment_compaction_declines_effects_and_non_simple_commands() {
    for script in [
        "LONG_ENVIRONMENT=$(date) cargo test",
        "LONG_ENVIRONMENT=\"$HOME\" cargo test",
        "LONG_ENVIRONMENT=$((1+2)) cargo test",
        "LONG_ENVIRONMENT=<(echo x) cargo test",
        "LONG_ENVIRONMENT=~/long/path cargo test",
        "LONG_ENVIRONMENT=path:~/other cargo test",
        "LONG_ENVIRONMENT=long\\ value cargo test",
        "LONG_ENVIRONMENT+=(longvalue) cargo test",
        "LONG_ENVIRONMENT[0]=longvalue cargo test",
        "LONG_ENVIRONMENT=(longvalue) cargo test",
        "LONG_ENVIRONMENT=literal $(echo cargo) test",
        "LONG_ENVIRONMENT=literal cargo test | cat",
        "LONG_ENVIRONMENT=literal cargo test && echo done",
        "LONG_ENVIRONMENT=literal cargo test >out",
        "LONG_ENVIRONMENT=literal cargo test &",
        "LONG_ENVIRONMENT=literal",
    ] {
        assert_eq!(shell_preview(script).as_deref(), Some(script), "{script:?}");
    }
    table(&[
        (
            "LONG_ENVIRONMENT=literal cargo test; echo one; echo two; echo three",
            Some("LONG_ENVIRONMENT=literal cargo test; echo one; echo two \u{b7} +1 more"),
        ),
        ("LONG_ENVIRONMENT=literal OTHER=value\ncargo test", None),
    ]);
    for space in ['\t', '\x0b', '\x0c'] {
        for (script, expected) in [
            (
                format!("LONG_ENVIRONMENT=literal\\{space}cargo test"),
                "LONG_ENVIRONMENT=literal\\ cargo test",
            ),
            (
                format!("LONG_ENVIRONMENT=literal\\{space}OTHER=value cargo test"),
                "LONG_ENVIRONMENT=literal\\ OTHER=value cargo test",
            ),
            (
                format!("LONG_ENVIRONMENT=literal OTHER=value\\{space}cargo test"),
                "LONG_ENVIRONMENT=literal OTHER=value\\ cargo test",
            ),
        ] {
            assert_eq!(
                shell_preview(&script).as_deref(),
                Some(expected),
                "{script:?}"
            );
        }
    }
}

#[test]
fn assignments_and_cwd_setup_stay_visible() {
    table(&[
        (
            "x=$(date)\ncd /tmp\ncargo test",
            Some("x=$(date); cd /tmp; cargo test"),
        ),
        // a standalone assignment list is a statement, not a nested form.
        ("x=1 y=2", Some("x=1 y=2")),
        // bash runs these as two commands; joining them would fabricate one.
        ("x=1 y=2\ncd /tmp", None),
    ]);
}

#[test]
fn comments_inside_a_joined_range_fall_back() {
    // a comment joined into the preview would swallow the following words.
    table(&[
        ("true && # why\n  echo next\ncargo test", None),
        ("if true # why\nthen echo yes\nfi", None),
        ("for f in a b # why\ndo echo \"$f\"; done", None),
        // between statements a comment is no operation and is not joined.
        ("echo a\n# note\necho b", Some("echo a; echo b")),
    ]);
}

#[test]
fn compound_bodies_are_never_joined_into_one_statement() {
    table(&[
        ("{ echo a\n echo b; } && echo c", None),
        ("if true; then\n echo a\nfi && echo b", None),
        ("{ echo a &&\n echo b; } && echo c", None),
        // one-line forms stay whole: nothing is joined here.
        (
            "{ echo a; echo b; } && echo c",
            Some("{ echo a; echo b; } && echo c"),
        ),
    ]);
}

#[test]
fn omitted_statements_are_counted_not_hidden() {
    table(&[
        (
            "echo a; echo b; echo c; echo d",
            Some("echo a; echo b; echo c \u{b7} +1 more"),
        ),
        ("echo a\necho b\necho c", Some("echo a; echo b; echo c")),
        (
            "echo a\necho b\necho c\necho d\necho e",
            Some("echo a; echo b; echo c \u{b7} +2 more"),
        ),
    ]);
}

#[test]
fn the_width_is_96_characters_and_the_count_is_never_cut() {
    let statement = format!("echo {}", "x".repeat(40));
    // a full-width preview keeps the whole omission suffix.
    let text = shown(&[statement.as_str(); 4].join("\n"));
    assert!(text.ends_with(" \u{2026} \u{b7} +1 more"), "{text:?}");
    assert!(text.chars().count() <= WIDTH, "{text:?}");
    // three long statements fill the line without a suffix.
    let text = shown(&[statement.as_str(); 3].join("\n"));
    assert!(text.ends_with(" \u{2026}"), "{text:?}");
    assert!(text.chars().count() <= WIDTH, "{text:?}");
    // counted in characters, not bytes.
    let wide = format!("echo {}", "\u{e9}".repeat(41));
    let text = shown(&[wide.as_str(); 3].join("\n"));
    assert!(text.ends_with(" \u{2026}"), "{text:?}");
    assert_eq!(text.chars().count(), WIDTH, "{text:?}");
    // a body that fits exactly is not marked.
    let text = shown(&"\u{e9}".repeat(WIDTH));
    assert_eq!(text.chars().count(), WIDTH);
    assert!(!text.ends_with('\u{2026}'), "{text:?}");
    let text = shown(&"\u{e9}".repeat(120));
    assert_eq!(text.chars().count(), WIDTH);
}

#[test]
fn a_header_split_across_lines_keeps_the_fallback() {
    // the preview names a header only when it fits on one line.
    table(&[
        ("for f in a b\ndo echo \"$f\"; done", None),
        ("if true\nthen echo yes; fi", None),
    ]);
}

#[test]
fn malformed_or_unfaithful_scripts_fall_back() {
    table(&[
        ("echo \"unterminated", None),
        ("echo 'multi\nline'", None),
        ("echo $(printf 'a\nb')", None),
        ("x=$(\n echo hi\n)", None),
        ("# only a comment", None),
        ("cat <<'EOF'\nno end", None),
        ("   ", None),
        ("", None),
        // a set and comments alone have no substantive statement.
        ("#!/bin/bash\n# setup only\nset -e\n", None),
        ("set -e\n# done\n", None),
    ]);
}

#[test]
fn previews_are_bounded_in_input_nodes_and_width() {
    assert_eq!(
        shell_preview(&"true\n".repeat(4_000)),
        None,
        "oversized input"
    );
    assert_eq!(shell_preview(&"a\n".repeat(3_000)), None, "node budget");
    // controls and bidi marks become blanks.
    let text = shown("echo \u{202e}value\u{001b}\u{2066}");
    assert_eq!(text, "echo  value");
    // deeply nested input is bounded by the walk, not by the call stack.
    let deep = format!("{}true{}", "(".repeat(8_000), ")".repeat(8_000));
    assert_eq!(shell_preview(&deep), None, "depth budget");
}

#[test]
fn a_surface_title_falls_back_to_the_first_line_and_a_count() {
    for (script, expected) in [
        ("cargo test -p ev-live", "cargo test -p ev-live"),
        (
            "for f in a b\ndo echo \"$f\"; done",
            "for f in a b \u{b7} +1 lines",
        ),
        ("  \n\n  echo   'a\n  b'\n", "echo 'a \u{b7} +1 lines"),
        ("echo \"unterminated", "echo \"unterminated"),
        ("", "Terminal"),
        ("\n  \n", "Terminal"),
    ] {
        assert_eq!(shell_title(script), expected, "{script:?}");
    }
}
