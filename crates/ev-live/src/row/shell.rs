//! A bounded structural preview of a shell script, for the line of a
//! shell call.
//!
//! The product reads the script with a Bash grammar and shows up to three
//! top-level statements in source order, joined by `; ` (a statement that
//! ends in `&` is followed by a space instead). A leading `set -e`,
//! `set -u`, `set -x` or `set -o pipefail` is setup and is skipped;
//! `&&`, `||` and pipelines stay whole; a loop, a conditional, a `case`
//! or a function definition shows its one-line header and an ellipsis; a
//! heredoc shows only the command that invokes it. Two forms are
//! recognized and named: a lone `python3 - <<'PY'` is `python3 · embedded
//! script`, and a lone command with a long literal assignment prefix
//! shows `env(N) ·` before the command. The preview is at most 96
//! characters; a script with more statements ends with ` · +N more`.
//!
//! Anything the preview cannot show faithfully gives `None` and the
//! caller keeps the script's first line: a syntax error, a comment inside
//! a construct the preview would join, a compound form inside a larger
//! statement, a header or body split across lines, a script over 16 KiB.
//! The preview is presentation only: nothing is evaluated or entered.

use std::cell::RefCell;

use tree_sitter::{Node, Parser};

use super::hints::invisible;

/// The longest script that is parsed.
const MAX_BYTES: usize = 16 * 1024;
/// How many nodes one preview may visit.
const MAX_NODES: usize = 4096;
/// Statements shown before the rest are counted.
const SHOWN: usize = 3;
/// Characters of a preview.
const WIDTH: usize = 96;
/// An assignment prefix longer than this many characters is folded.
const ENV_PREFIX: usize = 24;
/// Closes a body cut to fit the width, before the count of the rest.
const CUT: &str = " \u{2026}";

thread_local! {
    // a parser is made once per thread, not once per script.
    static PARSER: RefCell<Option<Parser>> = const { RefCell::new(None) };
}

fn parse(script: &str) -> Option<tree_sitter::Tree> {
    PARSER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let mut parser = Parser::new();
            parser
                .set_language(&tree_sitter_bash::LANGUAGE.into())
                .ok()?;
            *slot = Some(parser);
        }
        slot.as_mut()?.parse(script, None)
    })
}

/// The title of a process surface: the structural preview, else the first
/// line with its blanks squeezed and the count of the lines left out.
pub fn title(script: &str) -> String {
    if let Some(preview) = preview(script) {
        return preview;
    }
    let mut lines = script.lines().skip_while(|line| line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    let title = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = lines.count();
    if title.is_empty() {
        "Terminal".into()
    } else if rest > 0 {
        format!("{title} \u{b7} +{rest} lines")
    } else {
        title
    }
}

/// A preview of `script`, or `None` when it cannot be summarized
/// faithfully.
pub fn preview(script: &str) -> Option<String> {
    if script.len() > MAX_BYTES {
        return None;
    }
    let tree = parse(script)?;
    let root = tree.root_node();
    // an error anywhere, even in a subtree the walk skips, makes the
    // structure unreliable.
    if root.has_error() {
        return None;
    }
    let mut source = Source::new(script);
    source.scan(root)?;
    let statements = statements(root, &mut source.budget)?;
    let mut first = 0;
    while first < statements.len() && is_setup(&statements[first], script)? {
        first += 1;
    }
    let shown = &statements[first..];
    if shown.is_empty() {
        return None;
    }
    if let [only] = shown
        && let Some(label) = embedded_python(only, script).or_else(|| env_prefix(only, &source))
    {
        return Some(fit(&label, ""));
    }
    let mut body = String::new();
    for (at, statement) in shown.iter().take(SHOWN).enumerate() {
        if at > 0 {
            // a `&` ends its own statement: no `;` follows it.
            body.push_str(if shown[at - 1].background { " " } else { "; " });
        }
        body.push_str(&source.statement(statement)?);
    }
    let more = match shown.len().checked_sub(SHOWN) {
        Some(n) if n > 0 => format!(" \u{b7} +{n} more"),
        _ => String::new(),
    };
    let text = fit(&body, &more);
    (!text.is_empty()).then_some(text)
}

/// The body in one line of at most [`WIDTH`] characters with the suffix
/// whole: a body cut to fit ends with an ellipsis before the suffix, and
/// controls and bidi marks become spaces.
fn fit(body: &str, suffix: &str) -> String {
    let room = WIDTH.saturating_sub(suffix.chars().count());
    let cut = body.chars().count() > room;
    // a suffix as wide as the line leaves no room to mark the cut.
    let marker = if cut && room >= CUT.chars().count() {
        CUT
    } else {
        ""
    };
    let keep = room.saturating_sub(marker.chars().count());
    let mut shown: String = body
        .chars()
        .take(keep)
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    shown.truncate(shown.trim_end().len());
    shown.push_str(marker);
    shown.push_str(suffix);
    let blank = shown.len() - shown.trim_start().len();
    shown.drain(..blank);
    shown
}

/// Bytes of a plain command line: words, flags, paths, pipes, redirects.
#[allow(clippy::cast_possible_truncation)] // b is below 256
static PLAIN: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0;
    while b < 256 {
        let c = b as u8;
        table[b] = c.is_ascii_alphanumeric()
            || matches!(
                c,
                b' ' | b'-'
                    | b'_'
                    | b'.'
                    | b'/'
                    | b'='
                    | b':'
                    | b','
                    | b'@'
                    | b'%'
                    | b'+'
                    | b'|'
                    | b'>'
                    | b'~'
                    | b'*'
            );
        b += 1;
    }
    table
};

const KEYWORDS: [&str; 17] = [
    "for", "while", "until", "if", "case", "select", "function", "{", "(", "do", "done", "then",
    "else", "elif", "fi", "esac", "}",
];

/// A script that is one line of plain words, pipes and redirects: its
/// preview is itself, so the parser is not run. A command that starts
/// with an assignment, or with a word that opens or closes a construct,
/// is not one.
pub fn single_command(script: &str) -> Option<&str> {
    if !script.bytes().all(|b| PLAIN[b as usize]) {
        return None;
    }
    let text = script.trim_ascii();
    let first = text.split(' ').next()?;
    let special = first == "set" || first.contains('=') || KEYWORDS.contains(&first);
    (!text.is_empty() && !special).then_some(text)
}

/// A walk's budget: nodes it may still visit, so that the cost of a
/// preview is bounded whatever the script.
struct Budget(usize);

impl Budget {
    fn spend(&mut self) -> Option<()> {
        self.0 = self.0.checked_sub(1)?;
        Some(())
    }
}

/// The script, and where its comments and heredoc bodies are.
struct Source<'a> {
    text: &'a str,
    comments: Vec<usize>,
    /// Byte ranges of heredoc bodies and their end markers.
    holes: Vec<(usize, usize)>,
    budget: Budget,
}

struct Statement<'t> {
    node: Node<'t>,
    background: bool,
}

impl<'a> Source<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            comments: Vec::new(),
            holes: Vec::new(),
            budget: Budget(MAX_NODES),
        }
    }

    /// Finds the comments and heredoc payloads of the tree. The walk keeps
    /// its own stack: nesting is bounded by the budget, not by the call
    /// stack.
    fn scan(&mut self, root: Node<'_>) -> Option<()> {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            self.budget.spend()?;
            if node.is_error() || node.is_missing() {
                return None;
            }
            match node.kind() {
                "comment" => self.comments.push(node.start_byte()),
                "heredoc_body" | "heredoc_end" => {
                    self.holes.push((node.start_byte(), node.end_byte()));
                }
                _ => {
                    let mut cursor = node.walk();
                    stack.extend(node.children(&mut cursor));
                }
            }
        }
        Some(())
    }

    /// One statement in one line: a header and an ellipsis for a loop,
    /// a conditional, a `case` or a function, and the source of anything
    /// else it can read faithfully.
    fn statement(&mut self, statement: &Statement<'_>) -> Option<String> {
        let node = statement.node;
        let mut text = match node.kind() {
            // a definition's body is not a list of operations.
            "function_definition" => {
                let name = node.named_child(0)?;
                let name = self.render(node, name.start_byte(), name.end_byte())?;
                if name.is_empty() || name.chars().any(char::is_whitespace) {
                    return None;
                }
                format!("{name}() {{ \u{2026} }}")
            }
            "compound_statement" if opens_with(node, "{") => "{ \u{2026} }".into(),
            "subshell" => "( \u{2026} )".into(),
            "if_statement" => format!("{} \u{2026}", self.header(node, "then")?),
            "for_statement" | "c_style_for_statement" | "while_statement" => {
                let mut cursor = node.walk();
                let body = node
                    .children(&mut cursor)
                    .find(|child| child.kind() == "do_group")?;
                let end = body.start_byte() + "do".len();
                format!("{} \u{2026}", self.render(node, node.start_byte(), end)?)
            }
            "case_statement" => format!("{} \u{2026}", self.header(node, "in")?),
            // a redirect around a loop, a conditional or a function would
            // be separated from its header by the body.
            "redirected_statement" if wraps_compound(node) => return None,
            "command" | "pipeline" | "list" | "negated_command" | "test_command"
            | "declaration_command" | "unset_command" | "variable_assignment"
            | "variable_assignments" | "redirected_statement"
            // the arithmetic form of a compound statement has no braces.
            | "compound_statement" => self.render(node, node.start_byte(), node.end_byte())?,
            _ => return None,
        };
        if statement.background {
            text.push_str(" &");
        }
        (!text.is_empty()).then_some(text)
    }

    /// The source of `node` up to the end of its token `keyword`.
    fn header(&mut self, node: Node<'_>, keyword: &str) -> Option<String> {
        let mut cursor = node.walk();
        let end = node
            .children(&mut cursor)
            .find(|child| !child.is_named() && child.kind() == keyword)?
            .end_byte();
        self.render(node, node.start_byte(), end)
    }

    /// The source in `start..end` of one statement, in one line: heredoc
    /// payloads are dropped and line continuations joined. A line break
    /// the preview cannot prove is only layout (one inside a quote or a
    /// nested construct) gives `None` rather than a joined line that
    /// could fabricate a literal, and so does a comment in the range,
    /// which joining would let comment out the words after it.
    fn render(&mut self, statement: Node<'_>, start: usize, end: usize) -> Option<String> {
        if self.comments.iter().any(|&at| start <= at && at < end) {
            return None;
        }
        let mut out = String::new();
        let mut at = start;
        let mut wrapped = false;
        while at < end {
            if let Some(&(_, stop)) = self
                .holes
                .iter()
                .find(|&&(from, stop)| from <= at && at < stop)
            {
                at = stop;
                continue;
            }
            let segment_end = self
                .holes
                .iter()
                .map(|&(from, _)| from)
                .filter(|&from| from > at && from < end)
                .min()
                .unwrap_or(end);
            let segment = self.text.get(at..segment_end)?;
            for (offset, c) in segment.char_indices() {
                let index = at + offset;
                match c {
                    '\n' => {
                        // a backslash right before the break continues the line.
                        let continued =
                            self.text.as_bytes().get(index.wrapping_sub(1)) == Some(&b'\\');
                        if !self.joinable(statement, index, continued)? {
                            return None;
                        }
                        if continued && out.ends_with('\\') {
                            // drop the escape pair, not real separators.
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
        let text = out.trim().to_owned();
        (!text.is_empty() && !text.contains('\n')).then_some(text)
    }

    /// Whether the line break at `offset` may be joined: one before a
    /// heredoc body, one that continues a line, and one inside a list or a
    /// pipeline (after an operator) only continue a statement; any other
    /// separates operations.
    fn joinable(&mut self, statement: Node<'_>, offset: usize, continued: bool) -> Option<bool> {
        if self.holes.iter().any(|&(from, _)| from == offset + 1) {
            return Some(true);
        }
        let mut node = statement;
        loop {
            self.budget.spend()?;
            let mut cursor = node.walk();
            let inside = node
                .children(&mut cursor)
                .find(|c| c.is_named() && c.start_byte() <= offset && offset < c.end_byte());
            match inside {
                Some(child) if holds_statements(child.kind()) => return Some(false),
                Some(child) if !is_plain_part(child.kind()) => return Some(false),
                Some(child) => node = child,
                None => return Some(continued || matches!(node.kind(), "list" | "pipeline")),
            }
        }
    }
}

/// A form whose body holds statements of its own, so a break inside it
/// separates operations.
fn holds_statements(kind: &str) -> bool {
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

/// A kind with no statement bodies of its own, so a break inside it can
/// still be one a join may remove.
fn is_plain_part(kind: &str) -> bool {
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

fn wraps_compound(node: Node<'_>) -> bool {
    node.named_child(0)
        .is_some_and(|child| holds_statements(child.kind()))
}

fn opens_with(node: Node<'_>, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| !child.is_extra())
        .is_some_and(|child| child.kind() == token)
}

/// The statements of the script in order. Comments and separators are not
/// statements; a `&` marks the statement it ends.
fn statements<'t>(root: Node<'t>, budget: &mut Budget) -> Option<Vec<Statement<'t>>> {
    let mut found: Vec<Statement<'t>> = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        budget.spend()?;
        if child.is_extra() {
            continue;
        }
        if child.kind() == "&" {
            if let Some(last) = found.last_mut() {
                last.background = true;
            }
        } else if child.is_named() {
            found.push(Statement {
                node: child,
                background: false,
            });
        }
    }
    Some(found)
}

/// Whether the statement is a leading `set` with only the options the
/// product calls setup: `-e`, `-u`, `-x`, `-o pipefail` and clusters of
/// them. Any other spelling (`--`, operands, quotes, redirects, a list, a
/// negation, a `&`) is an operation the preview must not hide.
fn is_setup(statement: &Statement<'_>, script: &str) -> Option<bool> {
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
    Some(setup_options(&words))
}

fn setup_options(words: &[&str]) -> bool {
    if words.is_empty() {
        return false;
    }
    let mut at = 0;
    while at < words.len() {
        let Some(cluster) = words[at].strip_prefix('-') else {
            return false;
        };
        if cluster.is_empty() || cluster.starts_with('-') {
            return false;
        }
        let mut takes_name = false;
        let mut chars = cluster.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                'e' | 'u' | 'x' => {}
                // `-o` takes the next word, so it ends its cluster.
                'o' if chars.peek().is_none() => takes_name = true,
                _ => return false,
            }
        }
        if takes_name {
            at += 1;
            if words.get(at) != Some(&"pipefail") {
                return false;
            }
        }
        at += 1;
    }
    true
}

/// Only a literal Python invocation reading stdin from one quoted
/// heredoc: `python3 - <<'PY'`, with `-u` and `-B` each at most once. The
/// grammar leaves the bare `-` out of the command and can attach shell
/// operators to the heredoc, so the gaps in the source and every child of
/// the heredoc are checked.
fn embedded_python(statement: &Statement<'_>, script: &str) -> Option<String> {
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
    let python = name.utf8_text(script.as_bytes()).ok()?;
    if name.kind() != "command_name" || !matches!(python, "python" | "python3") {
        return None;
    }
    let mut label = python.to_owned();
    let (mut unbuffered, mut no_bytecode) = (false, false);
    let mut previous = name.end_byte();
    for word in words {
        // the grammar can drop escaped blanks that the shell keeps in a word.
        let gap = script.get(previous..word.start_byte())?;
        if gap.is_empty() || !gap.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            return None;
        }
        previous = word.end_byte();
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
    let gap = script
        .get(command.end_byte()..redirect.start_byte())?
        .trim_matches([' ', '\t']);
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
        .and_then(|d| d.strip_suffix('\''))
        .or_else(|| {
            delimiter
                .strip_prefix('"')
                .and_then(|d| d.strip_suffix('"'))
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
    label.push_str(" \u{b7} embedded script");
    Some(label)
}

/// `env(N) \u{b7} command` for a lone simple command whose literal
/// assignment prefix is longer than 24 characters: only a proven literal
/// prefix is hidden, and the command must be a plain word.
fn env_prefix(statement: &Statement<'_>, source: &Source<'_>) -> Option<String> {
    let node = statement.node;
    if statement.background || node.kind() != "command" {
        return None;
    }
    let script = source.text;
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    let mut count = 0;
    let mut previous = node.start_byte();
    let name = loop {
        let child = children.next()?;
        if child.is_extra() {
            return None;
        }
        if count > 0 {
            let gap = script.get(previous..child.start_byte())?;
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
        previous = child.end_byte();
    };
    let prefix = script.get(node.start_byte()..name.start_byte())?;
    if count == 0 || prefix.chars().count() <= ENV_PREFIX {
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
    // reading the command must not spend the budget of the walk that
    // follows when this form is declined.
    let mut probe = Source {
        text: source.text,
        comments: source.comments.clone(),
        holes: source.holes.clone(),
        budget: Budget(source.budget.0),
    };
    let command = probe.render(node, name.start_byte(), node.end_byte())?;
    Some(format!("env({count}) \u{b7} {command}"))
}

/// Whether `NAME=value` is an assignment with nothing dynamic in it:
/// an ASCII name, and a value of unquoted letters, digits and `_-./,:@%`
/// or literal single- or double-quoted text (a double-quoted `$`, backtick
/// or backslash is not literal; an unquoted `~` is not).
fn literal_assignment(text: &str) -> bool {
    let Some((name, value)) = text.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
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
