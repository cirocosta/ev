//! A bounded structural preview of a submitted shell script. The preview is
//! presentation only: execution, the expanded body and quotes keep the exact
//! source, and nothing here evaluates expansions or enters nested payloads.

use ev_gui::SharedString;
use tree_sitter::{Node, Parser};

use crate::tools::invisible;

/// Parse complete scripts up to this size; larger input keeps its legacy label.
const MAX_BYTES: usize = 16 * 1024;
/// Deterministic traversal bound for one preview.
const MAX_NODES: usize = 4096;
/// Statements shown before the rest are counted.
const SHOWN: usize = 3;
/// The compact one-line width shared with other hints.
const WIDTH: usize = 96;

/// A structural preview of `script`, or `None` when the script cannot be
/// summarized faithfully and the caller should keep its legacy label.
pub(crate) fn preview(script: &str) -> Option<SharedString> {
    if script.len() > MAX_BYTES {
        return None;
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(script, None)?;
    let root = tree.root_node();
    // an error anywhere, including inside a subtree the walk skips, makes the
    // structure unreliable: fall back before inspecting or skipping anything.
    if root.has_error() {
        return None;
    }
    let mut budget = Budget(MAX_NODES);
    let (mut comments, mut holes) = (Vec::new(), Vec::new());
    // remember comments and heredoc payloads: comments must never be joined
    // into following words, and heredoc bodies are not operations.
    inspect(root, &mut comments, &mut holes, &mut budget)?;
    let statements = statements(root, &mut budget)?;
    let mut first = 0;
    while first < statements.len() && setup(&statements[first], script)? {
        first += 1;
    }
    let substantive = &statements[first..];
    if substantive.is_empty() {
        return None;
    }
    if substantive.len() == 1
        && let Some(label) = embedded_python(&substantive[0], script)
    {
        return Some(compact(&label, "").into());
    }
    if substantive.len() == 1
        && let Some(label) =
            literal_environment(&substantive[0], script, &comments, &holes, &budget)
    {
        return Some(compact(&label, "").into());
    }
    let mut body = String::new();
    for (index, statement) in substantive.iter().take(SHOWN).enumerate() {
        // a background `&` ends its own statement: the next one follows with a
        // space, never the `&;` a foreground separator would produce.
        if index > 0 {
            body.push_str(if substantive[index - 1].background {
                " "
            } else {
                "; "
            });
        }
        body.push_str(&summarize(
            statement,
            script,
            &comments,
            &holes,
            &mut budget,
        )?);
    }
    let suffix = if substantive.len() > SHOWN {
        format!(" · +{} more", substantive.len() - SHOWN)
    } else {
        String::new()
    };
    let text = compact(&body, &suffix);
    (!text.is_empty()).then(|| text.into())
}

struct Budget(usize);

impl Budget {
    fn spend(&mut self) -> Option<()> {
        self.0 = self.0.checked_sub(1)?;
        Some(())
    }
}

struct Statement<'tree> {
    node: Node<'tree>,
    background: bool,
}

/// All root statements in source order. Comments, shebangs and separators are
/// not statements; a following `&` marks the statement it terminates.
fn statements<'tree>(root: Node<'tree>, budget: &mut Budget) -> Option<Vec<Statement<'tree>>> {
    let mut found: Vec<Statement<'tree>> = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        budget.spend()?;
        if child.is_extra() {
            continue;
        }
        if child.kind() == "&" {
            if let Some(statement) = found.last_mut() {
                statement.background = true;
            }
            continue;
        }
        if child.is_named() {
            found.push(Statement {
                node: child,
                background: false,
            });
        }
    }
    Some(found)
}

/// Collect the comments and heredoc payloads of `root` in one pass. The walk
/// keeps an explicit stack: nesting is bounded by the node budget, not by the
/// call stack.
fn inspect(
    root: Node,
    comments: &mut Vec<(usize, usize)>,
    holes: &mut Vec<(usize, usize)>,
    budget: &mut Budget,
) -> Option<()> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        budget.spend()?;
        if node.is_error() || node.is_missing() {
            return None;
        }
        match node.kind() {
            "comment" => comments.push((node.start_byte(), node.end_byte())),
            "heredoc_body" | "heredoc_end" => {
                holes.push((node.start_byte(), node.end_byte()));
            }
            _ => {
                let mut cursor = node.walk();
                stack.extend(node.children(&mut cursor));
            }
        }
    }
    Some(())
}

/// Only leading bare foreground `set` commands with literal, allowlisted
/// options are setup. Their effect stays in the exact body, and any other
/// spelling (`--`, operands, quotes, redirects, negations, lists) is an
/// operation that the preview must not hide.
fn setup(statement: &Statement, script: &str) -> Option<bool> {
    let node = statement.node;
    if statement.background || node.kind() != "command" {
        return Some(false);
    }
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    let name = children.next()?;
    if name.kind() != "command_name" || name.utf8_text(script.as_bytes()).ok()? != "set" {
        return Some(false);
    }
    let mut words = Vec::new();
    for child in children {
        if child.is_extra() {
            continue;
        }
        if child.kind() != "word" {
            return Some(false);
        }
        words.push(child.utf8_text(script.as_bytes()).ok()?);
    }
    Some(allowed_set_options(&words))
}

fn allowed_set_options(words: &[&str]) -> bool {
    if words.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < words.len() {
        let Some(cluster) = words[i].strip_prefix('-') else {
            return false;
        };
        if cluster.is_empty() || cluster.starts_with('-') {
            return false;
        }
        let mut pipefail = false;
        let mut chars = cluster.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                'e' | 'u' | 'x' => {}
                // `-o` takes the next word, so it must end the cluster.
                'o' if chars.peek().is_none() => pipefail = true,
                _ => return false,
            }
        }
        if pipefail {
            i += 1;
            if words.get(i) != Some(&"pipefail") {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// Recognize only a literal Python stdin invocation with one quoted heredoc.
/// The grammar omits the bare `-` from the command node and can attach shell
/// operators to the heredoc node, so both the source gap and all its children
/// need validation.
fn embedded_python(statement: &Statement, script: &str) -> Option<String> {
    let node = statement.node;
    if statement.background || node.kind() != "redirected_statement" {
        return None;
    }
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    let command = children.next()?;
    let redirect = children.next()?;
    if command.kind() != "command"
        || redirect.kind() != "heredoc_redirect"
        || children.next().is_some()
    {
        return None;
    }
    let mut cursor = command.walk();
    let mut words = command.children(&mut cursor);
    let name = words.next()?;
    let executable = name.utf8_text(script.as_bytes()).ok()?;
    if name.kind() != "command_name" || !matches!(executable, "python" | "python3") {
        return None;
    }
    let mut label = executable.to_string();
    let (mut unbuffered, mut no_bytecode) = (false, false);
    let mut previous_end = name.end_byte();
    for word in words {
        // grammar extras can omit escaped whitespace that the shell keeps in a word.
        let separator = script.get(previous_end..word.start_byte())?;
        if separator.is_empty() || !separator.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            return None;
        }
        previous_end = word.end_byte();
        let option = word.utf8_text(script.as_bytes()).ok()?;
        if word.kind() != "word" {
            return None;
        }
        match option {
            "-u" if !unbuffered => unbuffered = true,
            "-B" if !no_bytecode => no_bytecode = true,
            _ => return None,
        }
        label.push(' ');
        label.push_str(option);
    }
    let gap = script.get(command.end_byte()..redirect.start_byte())?;
    let gap = gap.trim_matches([' ', '\t']);
    if gap != "-" {
        return None;
    }
    let mut cursor = redirect.walk();
    let mut parts = redirect.children(&mut cursor);
    if parts.next()?.kind() != "<<" {
        return None;
    }
    let start = parts.next()?;
    if start.kind() != "heredoc_start" {
        return None;
    }
    let delimiter = start.utf8_text(script.as_bytes()).ok()?;
    let inner = delimiter
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| {
            delimiter
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
        })?;
    if inner.is_empty()
        || !inner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let next = parts.next()?;
    let end = if next.kind() == "heredoc_body" {
        parts.next()?
    } else {
        next
    };
    if end.kind() != "heredoc_end" || parts.next().is_some() {
        return None;
    }
    label.push_str(" · embedded script");
    Some(label)
}

/// Hide only a proven literal assignment prefix on a single simple command.
fn literal_environment(
    statement: &Statement,
    script: &str,
    comments: &[(usize, usize)],
    holes: &[(usize, usize)],
    budget: &Budget,
) -> Option<String> {
    let node = statement.node;
    if statement.background || node.kind() != "command" {
        return None;
    }
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    let mut count = 0;
    let mut previous_end = node.start_byte();
    let name = loop {
        let child = children.next()?;
        if child.is_extra() {
            return None;
        }
        if count > 0 {
            let gap = script.get(previous_end..child.start_byte())?;
            if gap.is_empty() || !gap.bytes().all(|b| matches!(b, b' ' | b'\t')) {
                return None;
            }
        }
        if child.kind() == "command_name" {
            break child;
        }
        if child.kind() != "variable_assignment"
            || !literal_assignment(child.utf8_text(script.as_bytes()).ok()?)
        {
            return None;
        }
        count += 1;
        previous_end = child.end_byte();
    };
    if count == 0
        || script
            .get(node.start_byte()..name.start_byte())?
            .chars()
            .count()
            <= 24
    {
        return None;
    }
    let executable = name.utf8_text(script.as_bytes()).ok()?;
    if executable.is_empty()
        || !executable
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
    {
        return None;
    }
    if children.any(|child| child.kind().contains("redirect")) {
        return None;
    }
    // literal values and horizontal gaps cannot hide prefix line breaks.
    // a declined recognizer must leave the structural walk's budget untouched.
    let mut validation_budget = Budget(budget.0);
    let command = render(
        node,
        name.start_byte(),
        node.end_byte(),
        script,
        comments,
        holes,
        &mut validation_budget,
    )?;
    Some(format!("env({count}) · {command}"))
}

fn literal_assignment(text: &str) -> bool {
    let Some((name, value)) = text.split_once('=') else {
        return false;
    };
    let mut chars = name.bytes();
    if !chars
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !chars.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return false;
    }
    let mut quote = None;
    for c in value.chars() {
        match (quote, c) {
            (None, '\'') => quote = Some('\''),
            (None, '"') => quote = Some('"'),
            (Some(q), c) if q == c => quote = None,
            (Some('\''), c) if !c.is_control() => {}
            (Some('"'), c) if !c.is_control() && !matches!(c, '$' | '`' | '\\') => {}
            (None, c)
                if c.is_alphanumeric()
                    || matches!(c, '_' | '-' | '.' | '/' | ',' | ':' | '@' | '%') => {}
            _ => return false,
        }
    }
    quote.is_none()
}

fn summarize(
    statement: &Statement,
    script: &str,
    comments: &[(usize, usize)],
    holes: &[(usize, usize)],
    budget: &mut Budget,
) -> Option<String> {
    let node = statement.node;
    let text = match node.kind() {
        // a function's body is a definition, never a list of operations.
        "function_definition" => {
            let name = node.named_child(0)?;
            let name = render(
                node,
                name.start_byte(),
                name.end_byte(),
                script,
                comments,
                holes,
                budget,
            )?;
            if name.is_empty() || name.chars().any(char::is_whitespace) {
                return None;
            }
            format!("{name}() {{ … }}")
        }
        // a loop or conditional keeps only its header: its body is not a list
        // of operations this preview can name.
        "compound_statement" if opens_with(node, "{") => "{ … }".into(),
        "subshell" => "( … )".into(),
        "if_statement" => format!(
            "{} …",
            header(node, "then", script, comments, holes, budget)?
        ),
        "for_statement" | "c_style_for_statement" | "while_statement" => {
            let mut cursor = node.walk();
            let body = node
                .children(&mut cursor)
                .find(|child| child.kind() == "do_group")?;
            let end = body.start_byte() + "do".len();
            format!(
                "{} …",
                render(node, node.start_byte(), end, script, comments, holes, budget)?
            )
        }
        "case_statement" => format!(
            "{} …",
            header(node, "in", script, comments, holes, budget)?
        ),
        "command"
        | "pipeline"
        | "list"
        | "negated_command"
        | "test_command"
        | "declaration_command"
        | "unset_command"
        | "variable_assignment"
        | "variable_assignments"
        // the arithmetic form of a compound statement, which has no braces.
        | "compound_statement" => render(
            node,
            node.start_byte(),
            node.end_byte(),
            script,
            comments,
            holes,
            budget,
        )?,
        "redirected_statement" => {
            if wraps_compound(node) {
                return None;
            }
            render(
                node,
                node.start_byte(),
                node.end_byte(),
                script,
                comments,
                holes,
                budget,
            )?
        }
        _ => return None,
    };
    let mut text = text;
    if statement.background {
        text.push_str(" &");
    }
    (!text.is_empty()).then_some(text)
}

fn header(
    node: Node,
    keyword: &str,
    script: &str,
    comments: &[(usize, usize)],
    holes: &[(usize, usize)],
    budget: &mut Budget,
) -> Option<String> {
    let mut cursor = node.walk();
    let end = node
        .children(&mut cursor)
        .find(|child| !child.is_named() && child.kind() == keyword)?
        .end_byte();
    render(
        node,
        node.start_byte(),
        end,
        script,
        comments,
        holes,
        budget,
    )
}

/// A form whose body holds its own statements, so a line break inside it
/// separates operations instead of continuing one.
fn compound(kind: &str) -> bool {
    matches!(
        kind,
        "function_definition"
            | "compound_statement"
            | "subshell"
            | "if_statement"
            | "for_statement"
            | "c_style_for_statement"
            | "while_statement"
            | "case_statement"
    )
}

/// A redirection around a loop, conditional or function is a form this
/// preview does not reconstruct: its header and its redirect would be
/// separated by the body.
fn wraps_compound(node: Node) -> bool {
    node.named_child(0)
        .is_some_and(|child| compound(child.kind()))
}

fn opens_with(node: Node, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| !child.is_extra())
        .is_some_and(|child| child.kind() == token)
}

/// Copy a source range, dropping heredoc payloads and joining line
/// continuations. A newline that falls inside a quoted or nested construct is
/// not joined: it could fabricate a literal, so the caller falls back. A
/// comment inside the range always falls back: joining it would comment out
/// the words that follow it.
fn render(
    statement: Node,
    start: usize,
    end: usize,
    script: &str,
    comments: &[(usize, usize)],
    holes: &[(usize, usize)],
    budget: &mut Budget,
) -> Option<String> {
    if comments
        .iter()
        .any(|&(comment, _)| start <= comment && comment < end)
    {
        return None;
    }
    let mut out = String::new();
    let mut at = start;
    let mut wrapped = false;
    while at < end {
        if let Some((_, hole_end)) = holes
            .iter()
            .copied()
            .find(|&(hole_start, hole_end)| hole_start <= at && at < hole_end)
        {
            at = hole_end;
            continue;
        }
        let segment_end = holes
            .iter()
            .copied()
            .filter(|&(hole_start, _)| hole_start > at && hole_start < end)
            .map(|(hole_start, _)| hole_start)
            .min()
            .unwrap_or(end);
        let segment = script.get(at..segment_end)?;
        for (offset, c) in segment.char_indices() {
            let index = at + offset;
            match c {
                '\n' => {
                    // a backslash immediately before the line break continues it.
                    let continuation = script.as_bytes().get(index.wrapping_sub(1)) == Some(&b'\\');
                    if !top_level_newline(statement, index, continuation, holes, budget)? {
                        return None;
                    }
                    if continuation && out.ends_with('\\') {
                        // remove only the escape pair, not real argument separators.
                        out.pop();
                        wrapped = false;
                    } else {
                        while out.ends_with([' ', '\t', '\r']) {
                            out.pop();
                        }
                        if !out.is_empty() && !out.ends_with(' ') {
                            out.push(' ');
                        }
                        wrapped = true;
                    }
                }
                ' ' | '\t' if wrapped => {}
                _ => {
                    out.push(c);
                    wrapped = false;
                }
            }
        }
        at = segment_end;
    }
    let text = out.trim().to_string();
    (!text.is_empty() && !text.contains('\n')).then_some(text)
}

/// Whether a line break at `offset` may be removed or joined. An escaped
/// break preserves existing token boundaries; heredoc and operator breaks
/// can become spaces. Other breaks separate operations and must not be joined.
fn top_level_newline(
    statement: Node,
    offset: usize,
    continuation: bool,
    holes: &[(usize, usize)],
    budget: &mut Budget,
) -> Option<bool> {
    if holes.iter().any(|&(start, _)| start == offset + 1) {
        return Some(true);
    }
    let mut node = statement;
    loop {
        budget.spend()?;
        let mut cursor = node.walk();
        let mut child_at = None;
        for child in node.children(&mut cursor) {
            if child.is_named() && child.start_byte() <= offset && offset < child.end_byte() {
                child_at = Some(child);
                break;
            }
        }
        match child_at {
            Some(child) if compound(child.kind()) => return Some(false),
            Some(child) if !descend(child.kind()) => return Some(false),
            Some(child) => node = child,
            None => return Some(continuation || matches!(node.kind(), "list" | "pipeline")),
        }
    }
}

/// Kinds that carry no statement bodies of their own, so a break inside them
/// can still be the candidate for a join.
fn descend(kind: &str) -> bool {
    matches!(
        kind,
        "command"
            | "pipeline"
            | "list"
            | "redirected_statement"
            | "negated_command"
            | "test_command"
            | "declaration_command"
            | "unset_command"
            | "variable_assignment"
            | "variable_assignments"
            | "array"
    )
}

/// A body cut to fit the line says so before the complete omission suffix.
const CUT: &str = " …";

/// Map control and bidi characters as the other one-line hints do, and keep
/// the preview within the compact width: a cut body ends with an ellipsis, and
/// the whole omission suffix always survives so its count is never lost.
fn compact(body: &str, suffix: &str) -> String {
    let room = WIDTH.saturating_sub(suffix.chars().count());
    let cut = body.chars().count() > room;
    // a suffix wide enough to fill the line would leave no room to mark it.
    let marker = if cut && room >= CUT.chars().count() {
        CUT
    } else {
        ""
    };
    let mut shown: String = body
        .chars()
        .take(room.saturating_sub(marker.chars().count()))
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    let end = shown.trim_end().len();
    shown.truncate(end);
    shown.push_str(marker);
    shown.push_str(suffix);
    let start = shown.len() - shown.trim_start().len();
    shown.drain(..start);
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(script: &str) -> String {
        preview(script)
            .map(String::from)
            .expect("a faithful preview")
    }

    #[test]
    fn setup_statements_are_demoted_only_when_narrow_and_literal() {
        assert_eq!(
            shown("set -e\ncargo fmt --check\ncargo test -p ev-session"),
            "cargo fmt --check; cargo test -p ev-session"
        );
        assert_eq!(shown("set -eu -o pipefail\ncargo test"), "cargo test");
        // no substantive statement remains: the caller keeps the legacy label.
        assert!(preview("set -euo pipefail").is_none());
        assert!(preview("set -e\n").is_none());
        // operands, quirks, redirects, negation and lists stay visible.
        for script in [
            "set -- dangerous; echo next",
            "set -e > file",
            "set -e && cargo test",
            "! set -e",
            "set -o noglob\ncargo test",
            "set -eu --\ncargo test",
            "set \"-e\"\ncargo test",
        ] {
            let text = shown(script);
            assert!(
                text.contains("set") || text.contains('!'),
                "{script:?}: {text}"
            );
        }
        assert_eq!(
            shown("set -- dangerous; echo next"),
            "set -- dangerous; echo next"
        );
        assert_eq!(shown("set -e > file"), "set -e > file");
        assert_eq!(shown("! set -e"), "! set -e");
        assert_eq!(shown("set \"-e\"\ncargo test"), "set \"-e\"; cargo test");
    }

    #[test]
    fn operators_and_terminators_survive_the_outline() {
        assert_eq!(shown("cargo fmt && cargo test"), "cargo fmt && cargo test");
        assert_eq!(
            shown("rg needle src | head -20"),
            "rg needle src | head -20"
        );
        assert_eq!(
            shown("true ||\n  cargo test |\n  head -20"),
            "true || cargo test | head -20"
        );
        // a background `&` ends its statement: the next one follows with a space.
        assert_eq!(shown("echo one & echo two"), "echo one & echo two");
        assert_eq!(shown("sleep 1 &\ncargo test"), "sleep 1 & cargo test");
        assert_eq!(shown("cargo test \\\n  --all"), "cargo test   --all");
    }

    #[test]
    fn line_continuations_preserve_argument_boundaries() {
        for (script, expected) in [
            ("printf '%s' foo\\\nbar", "printf '%s' foobar"),
            ("printf '%s' foo\\\n bar", "printf '%s' foo bar"),
            ("printf '%s' foo\\\n\\ bar", "printf '%s' foo\\ bar"),
            ("printf '%s' foo\\ \\\n bar", "printf '%s' foo\\  bar"),
            ("printf '%s' foo \\\nbar", "printf '%s' foo bar"),
            ("printf '%s' foo \\\n  bar", "printf '%s' foo   bar"),
        ] {
            assert_eq!(
                preview(script).map(String::from),
                Some(expected.to_string()),
                "{script:?}"
            );
        }
    }

    #[test]
    fn compound_forms_keep_a_recognizable_header() {
        assert_eq!(
            shown("for f in *.rs; do echo \"$f\"; done\ncargo test"),
            "for f in *.rs; do …; cargo test"
        );
        assert_eq!(
            shown("if true; then echo yes; else echo no; fi"),
            "if true; then …"
        );
        assert_eq!(
            shown("while read line; do\n  echo \"$line\"\ndone"),
            "while read line; do …"
        );
        assert_eq!(shown("f() {\n  echo body\n}\nf"), "f() { … }; f");
        assert_eq!(shown("{\n echo grouped\n}"), "{ … }");
    }

    #[test]
    fn heredocs_preview_the_invoking_command_only() {
        assert_eq!(
            shown("cat <<'EOF' > out\nrm -rf /\nEOF\necho after"),
            "cat <<'EOF' > out; echo after"
        );
        assert_eq!(
            shown("python3 - <<'PY'\nprint('hi')\nPY"),
            "python3 · embedded script"
        );
        assert_eq!(
            shown("cat <<'EOF' | grep x\nrm -rf /\nEOF"),
            "cat <<'EOF' | grep x"
        );
    }

    #[test]
    fn embedded_python_has_narrow_literal_boundaries() {
        for (script, expected) in [
            (
                "python -u -B - <<\"PY\"\nx\nPY",
                "python -u -B · embedded script",
            ),
            (
                "python3\t-u\t-B - <<'PY'\nx\nPY",
                "python3 -u -B · embedded script",
            ),
            (
                "set -e\npython3 - <<'PY'\nx\nPY",
                "python3 · embedded script",
            ),
        ] {
            assert_eq!(shown(script), expected, "{script:?}");
        }
        for (script, expected) in [
            ("python3 - <<PY\n$(echo x) `date`\nPY", "python3 - <<PY"),
            (
                "python3 -c 'print(1)' <<'PY'\nx\nPY",
                "python3 -c 'print(1)' <<'PY'",
            ),
            ("python3 -m mod <<'PY'\nx\nPY", "python3 -m mod <<'PY'"),
            ("python3 file.py <<'PY'\nx\nPY", "python3 file.py <<'PY'"),
            ("python3 -X dev - <<'PY'\nx\nPY", "python3 -X dev - <<'PY'"),
            ("python3 - <<'PY' arg\nx\nPY", "python3 - <<'PY' arg"),
            ("python3 - <<'PY' | cat\nx\nPY", "python3 - <<'PY' | cat"),
            (
                "python3 - <<'PY' && echo x\nx\nPY",
                "python3 - <<'PY' && echo x",
            ),
            ("python3 - <<'PY' >out\nx\nPY", "python3 - <<'PY' >out"),
            ("python3 - <<'PY' <input\nx\nPY", "python3 - <<'PY' <input"),
            ("<input python3 - <<'PY'\nx\nPY", "<input python3 - <<'PY'"),
            ("python3 - 2<<'PY'\nx\nPY", "python3 - 2<<'PY'"),
            ("A=1 python3 - <<'PY'\nx\nPY", "A=1 python3 - <<'PY'"),
            (
                "$(echo python3) - <<'PY'\nx\nPY",
                "$(echo python3) - <<'PY'",
            ),
            (
                "python3 - <<'PY'\nx\nPY\necho x",
                "python3 - <<'PY'; echo x",
            ),
            ("cat <<'PY'\nx\nPY", "cat <<'PY'"),
        ] {
            assert_eq!(
                preview(script).map(String::from),
                Some(expected.to_string()),
                "{script:?}"
            );
        }
        assert_eq!(preview("python3 - <<'PY' ; echo x\nx\nPY"), None);
        assert_eq!(preview("python3 - <<'PY' &\nx\nPY"), None);
        assert_eq!(preview("python3 - <<'A' <<'B'\nx\nA\ny\nB"), None);
        assert_eq!(preview("python3 - <<'PY'\nx"), None);
        assert_eq!(
            preview(&format!("python3 - <<'PY'\n{}\nPY", "x".repeat(MAX_BYTES))),
            None
        );
    }

    #[test]
    fn embedded_python_rejects_escaped_option_separators() {
        for space in ['\t', '\x0b', '\x0c'] {
            for (command, expected) in [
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
                    preview(&command).map(String::from),
                    Some(expected.to_string()),
                    "escaped whitespace must retain the structural source: {command:?}"
                );
            }
        }
    }

    #[test]
    fn long_literal_environment_prefixes_reveal_the_command() {
        assert_eq!(
            shown("LONG_ENVIRONMENT=literal cargo test --all"),
            "env(1) · cargo test --all"
        );
        assert_eq!(
            shown(&format!("A={} cargo test", "x".repeat(21))),
            format!("A={} cargo test", "x".repeat(21))
        );
        assert_eq!(
            shown(&format!("A={} cargo test", "x".repeat(22))),
            "env(1) · cargo test"
        );
        assert_eq!(
            shown(&format!("A={} cargo test", "é".repeat(22))),
            "env(1) · cargo test"
        );
        assert_eq!(
            shown("A='literal quoted value' A= EMPTY= cargo test"),
            "env(3) · cargo test"
        );
        assert_eq!(
            shown("A=\"literal quoted value\" cargo test"),
            "env(1) · cargo test"
        );
        assert_eq!(shown("GOOS=linux cargo test"), "GOOS=linux cargo test");
        assert_eq!(
            shown("LONG_ENVIRONMENT=literal cargo \\\n  test --all"),
            "env(1) · cargo   test --all"
        );
        let text = shown(&format!(
            "LONG_ENVIRONMENT=literal cargo test {}",
            "é".repeat(100)
        ));
        assert!(text.starts_with("env(1) · cargo test "));
        assert!(text.ends_with(" …"));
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
            assert_eq!(
                preview(script).map(String::from),
                Some(script.to_string()),
                "{script:?}"
            );
        }
        assert_eq!(
            shown("LONG_ENVIRONMENT=literal cargo test; echo one; echo two; echo three"),
            "LONG_ENVIRONMENT=literal cargo test; echo one; echo two · +1 more"
        );
        assert_eq!(
            preview("LONG_ENVIRONMENT=literal OTHER=value\ncargo test"),
            None
        );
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
                    preview(&script).map(String::from),
                    Some(expected.to_string()),
                    "{script:?}"
                );
            }
        }
    }

    #[test]
    fn assignments_and_cwd_setup_stay_visible() {
        assert_eq!(
            shown("x=$(date)\ncd /tmp\ncargo test"),
            "x=$(date); cd /tmp; cargo test"
        );
        // a standalone assignment list is a statement, not a nested form.
        assert_eq!(shown("x=1 y=2"), "x=1 y=2");
    }

    #[test]
    fn comments_inside_a_joined_range_fall_back() {
        // a comment joined into the preview would swallow the following words.
        for script in [
            "true && # why\n  echo next\ncargo test",
            "if true # why\nthen echo yes\nfi",
            "for f in a b # why\ndo echo \"$f\"; done",
        ] {
            assert_eq!(preview(script), None, "{script:?}");
        }
        // comments between statements are not operations and are not joined.
        assert_eq!(shown("echo a\n# note\necho b"), "echo a; echo b");
    }

    #[test]
    fn compound_bodies_are_never_joined_into_one_statement() {
        for script in [
            "{ echo a\n echo b; } && echo c",
            "if true; then\n echo a\nfi && echo b",
            "{ echo a &&\n echo b; } && echo c",
        ] {
            assert_eq!(preview(script), None, "{script:?}");
        }
        // one-line forms stay whole: nothing is joined here.
        assert_eq!(
            shown("{ echo a; echo b; } && echo c"),
            "{ echo a; echo b; } && echo c"
        );
    }

    #[test]
    fn a_bare_newline_inside_a_command_is_not_joined() {
        // bash runs these as two commands; joining them would fabricate one.
        assert_eq!(preview("x=1 y=2\ncd /tmp"), None);
    }

    #[test]
    fn background_setup_is_an_operation_not_a_demoted_setup() {
        assert_eq!(shown("set -e &\ncargo test"), "set -e & cargo test");
    }

    #[test]
    fn omitted_statements_are_counted_not_hidden() {
        assert_eq!(
            shown("echo a; echo b; echo c; echo d"),
            "echo a; echo b; echo c · +1 more"
        );
        assert_eq!(shown("echo a\necho b\necho c"), "echo a; echo b; echo c");
        assert_eq!(
            shown("echo a\necho b\necho c\necho d\necho e"),
            "echo a; echo b; echo c · +2 more"
        );
    }

    #[test]
    fn a_full_width_preview_keeps_the_whole_omission_suffix() {
        let statement = format!("echo {}", "x".repeat(40));
        let text = shown(&[statement.as_str(); 4].join("\n"));
        assert!(text.ends_with(" … · +1 more"), "{text:?}");
        assert!(text.chars().count() <= WIDTH, "{text:?}");
    }

    #[test]
    fn a_cut_outline_is_marked_within_the_compact_width() {
        // three long statements fill the row without an omission suffix.
        let script = vec![format!("echo {}", "x".repeat(40)); 3].join("\n");
        let text = shown(&script);
        assert!(text.ends_with(" …"), "{text:?}");
        assert!(text.chars().count() <= WIDTH, "{text:?}");

        // the cut body leaves room for the whole +N more suffix.
        let script = vec![format!("echo {}", "x".repeat(40)); 4].join("\n");
        let text = shown(&script);
        assert!(text.ends_with(" … · +1 more"), "{text:?}");
        assert!(text.chars().count() <= WIDTH, "{text:?}");
    }

    #[test]
    fn a_cut_outline_counts_unicode_characters_not_bytes() {
        let script = vec![format!("echo {}", "é".repeat(41)); 3].join("\n");
        let text = shown(&script);
        assert!(text.ends_with(" …"), "{text:?}");
        assert_eq!(text.chars().count(), WIDTH, "{text:?}");

        // a body that fits the width exactly is not marked.
        let text = shown(&"é".repeat(WIDTH));
        assert_eq!(text.chars().count(), WIDTH);
        assert!(!text.ends_with('…'), "{text:?}");
    }

    #[test]
    fn a_header_split_across_lines_keeps_the_fallback() {
        // the preview names a header only when it fits on one line.
        for script in [
            "for f in a b\ndo echo \"$f\"; done",
            "if true\nthen echo yes; fi",
        ] {
            assert_eq!(preview(script), None, "{script:?}");
        }
    }

    #[test]
    fn malformed_or_unfaithful_scripts_keep_the_legacy_label() {
        for script in [
            "echo \"unterminated",
            "echo 'multi\nline'",
            "echo $(printf 'a\nb')",
            "x=$(\n echo hi\n)",
            "# only a comment",
            "cat <<'EOF'\nno end",
            "   ",
            "",
        ] {
            assert_eq!(preview(script), None, "{script:?}");
        }
        // a set and comments alone have no substantive statement.
        assert_eq!(preview("#!/bin/bash\n# setup only\nset -e\n"), None);
        assert_eq!(preview("set -e\n# done\n"), None);
    }

    #[test]
    fn previews_are_bounded_in_input_nodes_and_width() {
        assert_eq!(preview(&"true\n".repeat(4_000)), None, "oversized input");
        assert_eq!(preview(&"a\n".repeat(3_000)), None, "node budget");
        let text = shown(&"é".repeat(120));
        assert_eq!(text.chars().count(), WIDTH);
        let text = shown("echo \u{202e}value\u{001b}\u{2066}");
        assert!(!text.chars().any(invisible), "{text:?}");
        assert_eq!(text, "echo  value");
        // deeply nested input is bounded by traversal, not by the call stack.
        let deep = format!("{}true{}", "(".repeat(8_000), ")".repeat(8_000));
        assert_eq!(preview(&deep), None, "depth budget");
    }
}
