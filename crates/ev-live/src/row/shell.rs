//! A bounded structural preview of a shell script, for a tool line.
//!
//! The product reads the script with a Bash grammar. This crate has no
//! parser dependency, so the preview is textual and conservative: it
//! handles scripts made of simple statements (one per line or split by
//! `;`), `&&`/`||`/pipelines kept whole, a trailing `&`, leading `set`
//! setup, heredocs (the invoking command only) and the embedded Python
//! form. Any compound form (`for`, `if`, `while`, `case`, functions,
//! groups, subshells), unbalanced quotes, line continuations, inline
//! comments, or a script over 16 KiB gives `None`, and the caller keeps
//! the first line.

/// Statements shown before the rest are counted.
const SHOWN: usize = 3;
const MAX_BYTES: usize = 16 * 1024;
const WIDTH: usize = 96;

struct Statement {
    text: String,
    background: bool,
}

/// A preview of `script`, or `None` when it cannot be summarized
/// faithfully.
pub fn preview(script: &str) -> Option<String> {
    if script.len() > MAX_BYTES {
        return None;
    }
    if let Some(simple) = single_command(script) {
        return Some(fit(simple, ""));
    }
    let statements = statements(script)?;
    let first = statements.iter().position(|s| !is_setup(&s.text))?;
    let rest = &statements[first..];
    if rest.len() == 1
        && let Some(label) = embedded_python(script, &rest[0].text)
    {
        return Some(label);
    }
    let mut body = String::new();
    for (at, statement) in rest.iter().take(SHOWN).enumerate() {
        if at > 0 {
            body.push_str(if rest[at - 1].background { " " } else { "; " });
        }
        body.push_str(&statement.text);
        if statement.background {
            body.push_str(" &");
        }
    }
    let more = rest.len().saturating_sub(SHOWN);
    let suffix = if more > 0 {
        format!(" +{more} more")
    } else {
        String::new()
    };
    Some(fit(&body, &suffix))
}

/// The body and its suffix in one line. A body cut to fit ends with an
/// ellipsis, before the count.
fn fit(body: &str, suffix: &str) -> String {
    let room = WIDTH.saturating_sub(suffix.chars().count());
    if body.len() <= room || body.chars().count() <= room {
        return format!("{body}{suffix}");
    }
    let cut: String = body.chars().take(room.saturating_sub(1)).collect();
    format!("{}…{suffix}", cut.trim_end())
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

/// A script that is one short line of plain words, pipes and redirects:
/// its preview is itself, without reading it as statements.
pub fn single_command(script: &str) -> Option<&str> {
    if !script.bytes().all(|b| PLAIN[b as usize]) {
        return None;
    }
    let text = script.trim_ascii();
    let first = text.split(' ').next()?;
    let keyword = first == "set"
        || COMPOUND
            .iter()
            .any(|k| first == k.trim() || (k.ends_with(' ') && text.starts_with(k)));
    (!text.is_empty() && !keyword).then_some(text)
}

const COMPOUND: [&str; 17] = [
    "for ",
    "while ",
    "until ",
    "if ",
    "case ",
    "select ",
    "function ",
    "{",
    "(",
    "do",
    "done",
    "then",
    "else",
    "elif",
    "fi",
    "esac",
    "}",
];

/// The simple statements of a script, or `None` for anything else.
fn statements(script: &str) -> Option<Vec<Statement>> {
    let mut out = Vec::new();
    let mut heredoc: Option<String> = None;
    for line in script.lines() {
        if let Some(delimiter) = &heredoc {
            if line.trim() == delimiter {
                heredoc = None;
            }
            continue;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.ends_with('\\') || line.contains('`') || line.contains("$(") {
            return None;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        if COMPOUND
            .iter()
            .any(|k| first == k.trim() || (k.ends_with(' ') && line.starts_with(k)))
            || first.starts_with('(')
            || first.starts_with('{')
            || line.contains("()")
        {
            return None;
        }
        let (line, delimiter) = match line.find("<<") {
            Some(at) if !line[at..].starts_with("<<<") => {
                let delimiter = heredoc_delimiter(&line[at + 2..])?;
                (line[..at].trim_end(), Some(delimiter))
            }
            _ => (line, None),
        };
        split_line(line, &mut out)?;
        heredoc = delimiter;
    }
    if heredoc.is_some() || out.is_empty() {
        return None;
    }
    Some(out)
}

fn heredoc_delimiter(rest: &str) -> Option<String> {
    let rest = rest.strip_prefix('-').unwrap_or(rest).trim_start();
    let word: String = rest
        .trim_start_matches(['\'', '"'])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!word.is_empty()).then_some(word)
}

/// Splits a line at top-level `;` and a trailing `&`; quotes must balance.
fn split_line(line: &str, out: &mut Vec<Statement>) -> Option<()> {
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut pieces: Vec<&str> = Vec::new();
    let mut prev = ' ';
    for (at, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if c == q && (q == '\'' || prev != '\\') {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                ';' => {
                    pieces.push(&line[start..at]);
                    start = at + 1;
                }
                '#' if prev.is_whitespace() => return None,
                _ => {}
            },
        }
        prev = c;
    }
    if quote.is_some() {
        return None;
    }
    pieces.push(&line[start..]);
    for piece in pieces {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let (text, background) = match piece.strip_suffix('&') {
            Some(text) if !text.ends_with('&') => (text.trim_end(), true),
            _ => (piece, false),
        };
        if text.is_empty() {
            return None;
        }
        out.push(Statement {
            text: text.to_string(),
            background,
        });
    }
    Some(())
}

/// `set -e`, `set -u`, `set -x`, `set -o pipefail` and clusters of those.
fn is_setup(statement: &str) -> bool {
    let mut words = statement.split_whitespace();
    if words.next() != Some("set") {
        return false;
    }
    let mut any = false;
    let mut words = words.peekable();
    while let Some(word) = words.next() {
        any = true;
        if word == "-o" {
            if words.next() != Some("pipefail") {
                return false;
            }
        } else if !(word.starts_with('-')
            && word.len() > 1
            && word[1..].chars().all(|c| matches!(c, 'e' | 'u' | 'x')))
        {
            return false;
        }
    }
    any
}

/// `python3 - <<'EOF'` with an optional `-u` and `-B`: `python3 · embedded
/// script`, which describes the syntax and not the script.
fn embedded_python(script: &str, statement: &str) -> Option<String> {
    let line = script
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let (command, rest) = line.split_once("<<")?;
    if rest.contains(';') || rest.contains('&') || rest.contains('|') {
        return None;
    }
    let delimiter = rest.trim();
    let word = delimiter.strip_prefix('\'')?.strip_suffix('\'')?;
    if word.is_empty() || !word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if !statement.starts_with("python") {
        return None;
    }
    let mut words = command.split_whitespace();
    let python = words
        .next()
        .filter(|w| matches!(*w, "python" | "python3"))?;
    let (mut unbuffered, mut no_bytecode, mut dash) = (false, false, false);
    for word in words {
        match word {
            "-u" if !unbuffered && !dash => unbuffered = true,
            "-B" if !no_bytecode && !dash => no_bytecode = true,
            "-" if !dash => dash = true,
            _ => return None,
        }
    }
    if !dash {
        return None;
    }
    let mut label = python.to_string();
    if unbuffered {
        label.push_str(" -u");
    }
    if no_bytecode {
        label.push_str(" -B");
    }
    label.push_str(" · embedded script");
    Some(label)
}
