//! Worker-owned, incremental syntax highlighting. Byte offsets refer to source UTF-8.
use std::{
    collections::BTreeSet,
    ops::{ControlFlow, Range},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tree_sitter::{InputEdit, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

/// Bounds the viewport work of one request: captures and their spans.
const BUDGET: Duration = Duration::from_millis(100);
/// Bounds one parse. A first parse reads the whole file (~70 ms for 1 MiB
/// of Rust on an M2, more on a busy machine); under BUDGET such files
/// stayed plain text for good, as a failed parse is not retried.
const PARSE_BUDGET: Duration = Duration::from_secs(1);
const MAX_CAPTURES: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Go,
    Rust,
    Python,
    JavaScript,
    Jsx,
    TypeScript,
    Tsx,
    Json,
    Yaml,
    Shell,
    Markdown,
}

impl Language {
    pub fn detect(path: &str, text: &str) -> Option<Self> {
        const EXTENSIONS: &[(&str, Language)] = &[
            ("go", Language::Go),
            ("rs", Language::Rust),
            ("py", Language::Python),
            ("pyw", Language::Python),
            ("pyi", Language::Python),
            ("js", Language::JavaScript),
            ("mjs", Language::JavaScript),
            ("cjs", Language::JavaScript),
            ("jsx", Language::Jsx),
            ("ts", Language::TypeScript),
            ("mts", Language::TypeScript),
            ("cts", Language::TypeScript),
            ("tsx", Language::Tsx),
            ("json", Language::Json),
            ("yaml", Language::Yaml),
            ("yml", Language::Yaml),
            ("sh", Language::Shell),
            ("bash", Language::Shell),
            ("zsh", Language::Shell),
            ("md", Language::Markdown),
            ("markdown", Language::Markdown),
        ];
        let path = Path::new(path);
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        EXTENSIONS
            .iter()
            .find(|(name, _)| *name == extension)
            .map(|(_, language)| *language)
            .or_else(|| Self::detect_script(path, text))
    }

    fn detect_script(path: &Path, text: &str) -> Option<Self> {
        if matches!(
            path.file_name().and_then(|s| s.to_str()),
            Some(".bashrc" | ".bash_profile" | ".zshrc" | ".profile")
        ) {
            return Some(Self::Shell);
        }
        let line = text.lines().next()?.strip_prefix("#!")?;
        let command = line
            .split_whitespace()
            .find(|part| {
                let name = part.rsplit('/').next().unwrap_or(part);
                matches!(name, "sh" | "bash" | "zsh" | "python" | "python3" | "node")
            })?
            .rsplit('/')
            .next()?;
        match command {
            "python" | "python3" => Some(Self::Python),
            "node" => Some(Self::JavaScript),
            _ => Some(Self::Shell),
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::JavaScript | Self::Jsx | Self::TypeScript | Self::Tsx => {
                self.javascript_grammar()
            }
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::Yaml => tree_sitter_yaml::LANGUAGE.into(),
            Self::Shell => tree_sitter_bash::LANGUAGE.into(),
            Self::Markdown => tree_sitter_md::LANGUAGE.into(),
        }
    }

    fn query(self) -> String {
        match self {
            Self::JavaScript | Self::Jsx | Self::TypeScript | Self::Tsx => self.javascript_query(),
            Self::Go => tree_sitter_go::HIGHLIGHTS_QUERY.into(),
            Self::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            Self::Python => tree_sitter_python::HIGHLIGHTS_QUERY.into(),
            Self::Json => tree_sitter_json::HIGHLIGHTS_QUERY.into(),
            Self::Yaml => tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
            Self::Shell => tree_sitter_bash::HIGHLIGHT_QUERY.into(),
            Self::Markdown => tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
        }
    }

    fn javascript_grammar(self) -> tree_sitter::Language {
        match self {
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            _ => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    fn javascript_query(self) -> String {
        let js = tree_sitter_javascript::HIGHLIGHT_QUERY;
        let jsx = tree_sitter_javascript::JSX_HIGHLIGHT_QUERY;
        match self {
            Self::Jsx => format!("{js}\n{jsx}"),
            Self::TypeScript => format!("{js}\n{}", tree_sitter_typescript::HIGHLIGHTS_QUERY),
            Self::Tsx => format!("{js}\n{jsx}\n{}", tree_sitter_typescript::HIGHLIGHTS_QUERY),
            _ => js.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    String,
    Keyword,
    Number,
    Type,
    Function,
    Variable,
    Constant,
    Property,
    Operator,
    Punctuation,
    Heading,
    Emphasis,
    Link,
}

impl Kind {
    fn capture(name: &str) -> Option<Self> {
        const CAPTURES: &[(&str, Kind)] = &[
            ("comment", Kind::Comment),
            ("string", Kind::String),
            ("character", Kind::String),
            ("escape", Kind::String),
            ("keyword", Kind::Keyword),
            ("boolean", Kind::Keyword),
            ("conditional", Kind::Keyword),
            ("repeat", Kind::Keyword),
            ("exception", Kind::Keyword),
            ("include", Kind::Keyword),
            ("number", Kind::Number),
            ("float", Kind::Number),
            ("type", Kind::Type),
            ("constructor", Kind::Type),
            ("function", Kind::Function),
            ("method", Kind::Function),
            ("variable", Kind::Variable),
            ("constant", Kind::Constant),
            ("property", Kind::Property),
            ("attribute", Kind::Property),
            ("tag", Kind::Property),
            ("operator", Kind::Operator),
            ("punctuation", Kind::Punctuation),
        ];
        if name == "constant.numeric" || name.starts_with("constant.numeric.") {
            return Some(Self::Number);
        }
        let prefix = name.split('.').next()?;
        if matches!(prefix, "text" | "markup") {
            return Self::text_capture(name);
        }
        CAPTURES
            .iter()
            .find(|(name, _)| *name == prefix)
            .map(|(_, kind)| *kind)
    }

    fn text_capture(name: &str) -> Option<Self> {
        match name.split('.').nth(1)? {
            "title" | "heading" => Some(Self::Heading),
            "literal" | "raw" => Some(Self::String),
            "uri" | "reference" | "link" => Some(Self::Link),
            "emphasis" | "strong" | "strike" | "strikethrough" => Some(Self::Emphasis),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: Kind,
}

/// Construct before mutating the caller's buffer. Ranges must be valid UTF-8 boundaries.
#[derive(Clone, Debug)]
pub struct Edit {
    pub range: Range<usize>,
    pub inserted: String,
    input: InputEdit,
}
impl Edit {
    pub fn new(old_text: &str, range: Range<usize>, inserted: &str) -> Self {
        assert!(
            range.start <= range.end
                && old_text.is_char_boundary(range.start)
                && old_text.is_char_boundary(range.end)
        );
        let start_position = point(&old_text[..range.start]);
        let inserted_end = point(inserted);
        let new_end_position = Point::new(
            start_position.row + inserted_end.row,
            if inserted_end.row == 0 {
                start_position.column + inserted_end.column
            } else {
                inserted_end.column
            },
        );
        let input = InputEdit {
            start_byte: range.start,
            old_end_byte: range.end,
            new_end_byte: range.start + inserted.len(),
            start_position,
            old_end_position: advance_point(start_position, &old_text[range.clone()]),
            new_end_position,
        };
        Self {
            range,
            inserted: inserted.into(),
            input,
        }
    }
}
fn advance_point(start: Point, text: &str) -> Point {
    let end = point(text);
    Point::new(
        start.row + end.row,
        if end.row == 0 {
            start.column + end.column
        } else {
            end.column
        },
    )
}
fn point(text: &str) -> Point {
    let row = text.bytes().filter(|&b| b == b'\n').count();
    let column = text.rfind('\n').map_or(text.len(), |i| text.len() - i - 1);
    Point::new(row, column)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Ready(Vec<Span>),
    BudgetFallback,
}

/// Own on a worker, never on the UI thread. No document revision is stored here.
pub struct Engine {
    text: String,
    syntax: Syntax,
    inline: Option<Syntax>,
    dirty: bool,
    cancel: Arc<AtomicBool>,
}
/// A grammar's highlight query, by language and whether it is the
/// markdown inline pass.
type Compiled = ((Language, bool), Arc<Query>);

struct Syntax {
    parser: Parser,
    query: Arc<Query>,
    tree: Option<Tree>,
}
impl Syntax {
    #[cfg(test)]
    fn new(language: &tree_sitter::Language, query: &str) -> Result<Self, String> {
        let query = Query::new(language, query).map_err(|e| e.to_string())?;
        Self::with(language, Arc::new(query))
    }

    fn with(language: &tree_sitter::Language, query: Arc<Query>) -> Result<Self, String> {
        let mut parser = Parser::new();
        parser.set_language(language).map_err(|e| e.to_string())?;
        Ok(Self {
            parser,
            query,
            tree: None,
        })
    }

    /// A syntax with the query compiled once per grammar: compiling Rust's
    /// highlights took ~11 ms of every file open.
    fn cached(
        key: (Language, bool),
        language: &tree_sitter::Language,
        source: impl FnOnce() -> String,
    ) -> Result<Self, String> {
        static QUERIES: Mutex<Vec<Compiled>> = Mutex::new(Vec::new());
        let mut queries = QUERIES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let query = if let Some((_, query)) = queries.iter().find(|(k, _)| *k == key) {
            query.clone()
        } else {
            let query = Arc::new(Query::new(language, &source()).map_err(|e| e.to_string())?);
            queries.push((key, query.clone()));
            query
        };
        drop(queries);
        Self::with(language, query)
    }

    fn parse(&mut self, text: &str, deadline: Instant, cancel: &AtomicBool) -> bool {
        let mut progress = |_: &tree_sitter::ParseState| expired(deadline, cancel);
        let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
        let tree = self.parser.parse_with_options(
            &mut |offset, _| &text.as_bytes()[offset..],
            self.tree.as_ref(),
            Some(options),
        );
        if let Some(tree) = tree {
            self.tree = Some(tree);
            true
        } else {
            // cancelled parses must not resume with a different input after the next edit.
            self.parser.reset();
            self.tree = None;
            false
        }
    }

    fn captures(
        &self,
        text: &str,
        range: Range<usize>,
        deadline: Instant,
        output: &mut Vec<Capture>,
        cancel: &AtomicBool,
    ) -> bool {
        let Some(tree) = &self.tree else { return false };
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(range.clone());
        cursor.set_match_limit(4096);
        let mut cancelled = false;
        let mut progress = |_: &tree_sitter::QueryCursorState| {
            let result = expired(deadline, cancel);
            cancelled |= result.is_break();
            result
        };
        let options = tree_sitter::QueryCursorOptions::new().progress_callback(&mut progress);
        let mut matches =
            cursor.matches_with_options(&self.query, tree.root_node(), text.as_bytes(), options);
        while let Some(m) = matches.next() {
            for c in m.captures {
                let name = self.query.capture_names()[c.index as usize];
                if let Some(capture) = Capture::from_node(c.node, name, &range, m.pattern_index) {
                    output.push(capture);
                }
            }
            if output.len() >= MAX_CAPTURES || expired(deadline, cancel).is_break() {
                return false;
            }
        }
        drop(matches);
        !cancelled && !cursor.did_exceed_match_limit()
    }
}
fn expired(deadline: Instant, cancel: &AtomicBool) -> ControlFlow<()> {
    if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

impl Engine {
    pub fn text(&self) -> &str {
        &self.text
    }

    #[cfg(test)]
    pub fn new(text: String, language: Language) -> Result<Self, String> {
        Self::new_with_cancel(text, language, Arc::new(AtomicBool::new(false)))
    }

    pub fn new_with_cancel(
        text: String,
        language: Language,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let syntax = Syntax::cached((language, false), &language.grammar(), || language.query())?;
        let inline = if language == Language::Markdown {
            Some(Syntax::cached(
                (language, true),
                &tree_sitter_md::INLINE_LANGUAGE.into(),
                || tree_sitter_md::HIGHLIGHT_QUERY_INLINE.into(),
            )?)
        } else {
            None
        };
        Ok(Self {
            text,
            syntax,
            inline,
            dirty: true,
            cancel,
        })
    }

    pub fn edit(&mut self, edit: Edit) {
        if let Some(tree) = &mut self.syntax.tree {
            tree.edit(&edit.input);
        }
        self.text.replace_range(edit.range, &edit.inserted);
        self.dirty = true;
    }

    /// Returns sorted, nonoverlapping source spans clipped to valid UTF-8 viewport boundaries.
    /// Budget exhaustion returns plain text. Use `highlight_outcome` to avoid automatic retries.
    #[cfg(test)]
    pub fn highlight(&mut self, range: Range<usize>) -> Vec<Span> {
        match self.highlight_outcome(range) {
            Outcome::Ready(spans) => spans,
            Outcome::BudgetFallback => Vec::new(),
        }
    }

    /// A fallback completes this request; callers should not immediately retry it.
    pub fn highlight_outcome(&mut self, range: Range<usize>) -> Outcome {
        let range = viewport(&self.text, range);
        if self.cancel.load(Ordering::Relaxed) {
            return Outcome::BudgetFallback;
        }
        if range.is_empty() {
            return Outcome::Ready(Vec::new());
        }
        if self.dirty && !self.parse(Instant::now() + PARSE_BUDGET) {
            return Outcome::BudgetFallback;
        }
        let deadline = Instant::now() + BUDGET;
        let mut captures = Vec::new();
        if !self.syntax.captures(
            &self.text,
            range.clone(),
            deadline,
            &mut captures,
            &self.cancel,
        ) {
            return Outcome::BudgetFallback;
        }
        if !self.capture_inline(range, deadline, &mut captures) {
            return Outcome::BudgetFallback;
        }
        match normalize(&captures, deadline, &self.cancel) {
            Some(spans) => Outcome::Ready(spans),
            None => Outcome::BudgetFallback,
        }
    }
    fn parse(&mut self, deadline: Instant) -> bool {
        if !self.syntax.parse(&self.text, deadline, &self.cancel) {
            return false;
        }
        self.dirty = false;
        true
    }

    fn capture_inline(
        &mut self,
        range: Range<usize>,
        deadline: Instant,
        captures: &mut Vec<Capture>,
    ) -> bool {
        let Some(inline) = &mut self.inline else {
            return true;
        };
        let tree = self.syntax.tree.as_ref().expect("parsed tree");
        let Some(ranges) = inline_ranges(tree, range.clone(), deadline, &self.cancel) else {
            return false;
        };
        if ranges.is_empty() {
            return true;
        }
        inline.tree = None;
        if inline.parser.set_included_ranges(&ranges).is_err()
            || !inline.parse(&self.text, deadline, &self.cancel)
        {
            return false;
        }
        inline.captures(&self.text, range, deadline, captures, &self.cancel)
    }
}

fn viewport(text: &str, range: Range<usize>) -> Range<usize> {
    let mut start = range.start.min(text.len());
    let mut end = range.end.min(text.len());
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    start..end.max(start)
}

// markdown's inline grammar is a structural second pass, not language injection.
fn inline_ranges(
    tree: &Tree,
    viewport: Range<usize>,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Option<Vec<tree_sitter::Range>> {
    let mut ranges = Vec::new();
    let mut cursor = tree.walk();
    loop {
        if expired(deadline, cancel).is_break() {
            return None;
        }
        let node = cursor.node();
        let overlaps = node.start_byte() < viewport.end && node.end_byte() > viewport.start;
        if overlaps && node.kind() == "inline" {
            ranges.push(node.range());
        } else if overlaps && cursor.goto_first_child() {
            continue;
        }
        if !next_branch(&mut cursor) {
            return Some(ranges);
        }
    }
}

fn next_branch(cursor: &mut tree_sitter::TreeCursor<'_>) -> bool {
    loop {
        if cursor.goto_next_sibling() {
            return true;
        }
        if !cursor.goto_parent() {
            return false;
        }
    }
}

struct Capture {
    range: Range<usize>,
    kind: Option<Kind>,
    priority: usize,
    width: usize,
}

impl Capture {
    fn from_node(
        node: tree_sitter::Node<'_>,
        name: &str,
        viewport: &Range<usize>,
        priority: usize,
    ) -> Option<Self> {
        let kind = match node.kind() {
            "integer_literal" | "float_literal" if name == "constant.builtin" => Some(Kind::Number),
            _ => Kind::capture(name),
        };
        if kind.is_none() && name != "none" {
            return None;
        }
        let source = node.byte_range();
        let range = source.start.max(viewport.start)..source.end.min(viewport.end);
        (range.start < range.end).then_some(Self {
            range,
            kind,
            priority,
            width: source.len(),
        })
    }
}

// sweep overlapping captures: narrower nodes win; later query patterns break ties.
// `@none` remains in the sweep so fenced code stays uncolored without injections.
fn normalize(captures: &[Capture], deadline: Instant, cancel: &AtomicBool) -> Option<Vec<Span>> {
    let events = capture_events(captures, deadline, cancel)?;
    let mut active: BTreeSet<(usize, std::cmp::Reverse<usize>, usize)> = BTreeSet::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut previous = 0;
    for (offset, start, i) in events {
        if expired(deadline, cancel).is_break() {
            return None;
        }
        emit_winner(
            &mut spans,
            previous..offset,
            active.first().map(|&(_, _, winner)| &captures[winner]),
        );
        let c = &captures[i];
        let key = (c.width, std::cmp::Reverse(c.priority), i);
        if start {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = offset;
    }
    Some(spans)
}
fn capture_events(
    captures: &[Capture],
    deadline: Instant,
    cancel: &AtomicBool,
) -> Option<Vec<(usize, bool, usize)>> {
    let mut events = Vec::with_capacity(captures.len() * 2);
    for (i, c) in captures.iter().enumerate() {
        if expired(deadline, cancel).is_break() {
            return None;
        }
        events.push((c.range.start, true, i));
        events.push((c.range.end, false, i));
    }
    if expired(deadline, cancel).is_break() {
        return None;
    }
    events.sort_unstable();
    Some(events)
}

fn emit_winner(spans: &mut Vec<Span>, range: Range<usize>, winner: Option<&Capture>) {
    if range.is_empty() {
        return;
    }
    if let Some(winner) = winner {
        append_span(spans, range, winner.kind);
    }
}

fn append_span(spans: &mut Vec<Span>, range: Range<usize>, kind: Option<Kind>) {
    let Some(kind) = kind else { return };
    if let Some(last) = spans.last_mut()
        && last.kind == kind
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    spans.push(Span { range, kind });
}

#[cfg(test)]
mod tests {
    use super::*;
    const CASES: &[(Language, &str)] = &[
        (
            Language::Go,
            "package main\n/* α\ncomment */\nfunc main() { x := `a\nb`; _ = x }\n",
        ),
        (
            Language::Rust,
            "/* outer /* nested */ end */\nfn main() { let x = r#\"α\nraw\"#; }\n",
        ),
        (
            Language::Python,
            "# comment\ndef f():\n    x = f'''α\n{1 + 2}'''\n    return x\n",
        ),
        (
            Language::JavaScript,
            "/* α\ncomment */\nconst f = () => `hello\n${1 + 2}`;\n",
        ),
        (
            Language::Jsx,
            "/* α\ncomment */\nconst x = <div title=\"a\">hello {1}</div>;\n",
        ),
        (
            Language::TypeScript,
            "/* α\ncomment */\ninterface Foo { x: string }\nconst x: Foo = {x: `a\nb`};\n",
        ),
        (
            Language::Tsx,
            "/* α\ncomment */\nconst x: Foo = <div title=\"a\">hello {1}</div>;\n",
        ),
        (
            Language::Json,
            "{\n  \"α\": [true, null, 42, \"escaped\\ntext\"]\n}\n",
        ),
        (
            Language::Yaml,
            "# α\nkey: |\n  multiline\n  value\nlist: [true, 42]\n",
        ),
        (
            Language::Shell,
            "# α\ncat <<'EOF'\nhello $literal\nEOF\necho \"${HOME}\"\n",
        ),
        (
            Language::Markdown,
            "# α title\n\n**strong\ntext** and `code` [link](https://example.com)\n\n```rust\nfn main() {}\n```\n",
        ),
    ];

    #[test]
    fn bundled_queries_and_multiline_incremental_equivalence() {
        for &(language, original) in CASES {
            let mut text = original.to_string();
            let mut engine = Engine::new(text.clone(), language).unwrap();
            let spans = engine.highlight(0..text.len());
            assert!(!spans.is_empty(), "{language:?}");
            validate(&text, &spans);
            let at = text.find('α').unwrap();
            for (range, inserted) in [(at..at + 'α'.len_utf8(), "β\nγ"), (0..0, "\n"), (1..2, "")]
            {
                engine.edit(Edit::new(&text, range.clone(), inserted));
                text.replace_range(range, inserted);
                let incremental = engine.highlight(0..text.len());
                let fresh = Engine::new(text.clone(), language)
                    .unwrap()
                    .highlight(0..text.len());
                assert_eq!(incremental, fresh, "{language:?}");
                validate(&text, &incremental);
            }
        }
    }

    fn validate(text: &str, spans: &[Span]) {
        let mut end = 0;
        for span in spans {
            assert!(span.range.start >= end && span.range.start < span.range.end);
            assert!(text.get(span.range.clone()).is_some());
            end = span.range.end;
        }
    }

    #[test]
    fn byte_points_are_computed_before_mutation() {
        let edit = Edit::new("α\r\nbc\nd", 5..7, "é\nx");
        assert_eq!(edit.input.start_position, Point::new(1, 1));
        assert_eq!(edit.input.old_end_position, Point::new(2, 0));
        assert_eq!(edit.input.new_end_position, Point::new(2, 1));
        assert_eq!(edit.input.new_end_byte, 9);
    }

    #[test]
    fn viewport_offsets_are_deterministic_and_utf8_safe() {
        let text = "/* α\nβ */\nfn main() { let x = \"γ\"; }";
        let mut engine = Engine::new(text.into(), Language::Rust).unwrap();
        let all = engine.highlight(0..text.len());
        let range = 4..text.len() - 2;
        let actual = engine.highlight(range.clone());
        let clipped = viewport(text, range);
        let expected: Vec<_> = all
            .into_iter()
            .filter_map(|s| {
                let range = s.range.start.max(clipped.start)..s.range.end.min(clipped.end);
                (range.start < range.end).then_some(Span {
                    range,
                    kind: s.kind,
                })
            })
            .collect();
        assert_eq!(actual, expected);
        validate(text, &actual);
        assert_eq!(engine.highlight(usize::MAX..usize::MAX), []);
    }

    #[test]
    fn detects_extensions_and_script_interpreters() {
        for (path, text, expected) in [
            ("x.TSX", "", Some(Language::Tsx)),
            (
                "script",
                "#!/usr/bin/env -S python3 -u\n",
                Some(Language::Python),
            ),
            ("script", "#!/bin/bash\n", Some(Language::Shell)),
            ("x.txt", "ordinary prose", None),
        ] {
            assert_eq!(Language::detect(path, text), expected);
        }
    }

    #[test]
    fn markdown_inline_and_fenced_code() {
        let text = "**strong** and `code`\n\n```rust\nfn main() {}\n```\n";
        let spans = Engine::new(text.into(), Language::Markdown)
            .unwrap()
            .highlight(0..text.len());
        assert!(spans.iter().any(|s| s.kind == Kind::Emphasis));
        let code = text.find("fn main").unwrap();
        assert!(!spans.iter().any(|s| s.range.contains(&code)));
    }

    #[test]
    fn expected_tokens_for_every_language() {
        for (language, text, token, kind) in [
            (
                Language::Go,
                "package main\nfunc f() {}",
                "func",
                Kind::Keyword,
            ),
            (
                Language::Rust,
                "fn main() { let n = 42; }",
                "42",
                Kind::Number,
            ),
            (
                Language::Python,
                "def f():\n    return 42",
                "return",
                Kind::Keyword,
            ),
            (
                Language::JavaScript,
                "const x = `hello ${42}`;",
                "42",
                Kind::Number,
            ),
            (
                Language::Jsx,
                "const x = <div title=\"yes\" />;",
                "title",
                Kind::Property,
            ),
            (
                Language::TypeScript,
                "const x: string = `hello ${42}`;",
                "42",
                Kind::Number,
            ),
            (
                Language::Tsx,
                "const x = <div title=\"yes\" />;",
                "title",
                Kind::Property,
            ),
            (Language::Json, "{\"value\": 42}", "42", Kind::Number),
            (Language::Yaml, "value: 42\n", "42", Kind::Number),
            (
                Language::Shell,
                "# comment\necho hello",
                "# comment",
                Kind::Comment,
            ),
            (Language::Markdown, "# heading\n", "heading", Kind::Heading),
        ] {
            let spans = Engine::new(text.into(), language)
                .unwrap()
                .highlight(0..text.len());
            let start = text.find(token).unwrap();
            assert!(
                spans.iter().any(|s| s.kind == kind
                    && s.range.start <= start
                    && s.range.end >= start + token.len()),
                "{language:?}: {spans:?}"
            );
        }
    }

    #[test]
    fn cancellation_and_normalization_budget_are_explicit() {
        let cancel = Arc::new(AtomicBool::new(true));
        let mut engine =
            Engine::new_with_cancel("fn main() {}".into(), Language::Rust, cancel.clone()).unwrap();
        assert_eq!(engine.highlight_outcome(0..12), Outcome::BudgetFallback);
        cancel.store(false, Ordering::Relaxed);
        assert!(matches!(engine.highlight_outcome(0..12), Outcome::Ready(_)));
        assert!(normalize(&[], Instant::now().checked_sub(BUDGET).unwrap(), &cancel).is_none());
    }

    #[test]
    fn unknown_captures_do_not_mask_valid_tokens() {
        let cancel = AtomicBool::new(false);
        let mut syntax = Syntax::new(
            &Language::Rust.grammar(),
            "(integer_literal) @number\n(integer_literal) @unrecognized",
        )
        .unwrap();
        // the names are under test, not the budget, which a busy machine
        // running every test at once can spend.
        let deadline = Instant::now() + Duration::from_secs(30);
        let text = "fn main() { 42; }";
        assert!(syntax.parse(text, deadline, &cancel));
        let mut captures = Vec::new();
        assert!(syntax.captures(text, 0..text.len(), deadline, &mut captures, &cancel));
        let spans = normalize(&captures, deadline, &cancel).unwrap();
        assert_eq!(
            spans,
            vec![Span {
                range: 12..14,
                kind: Kind::Number
            }]
        );
    }

    #[test]
    fn template_text_and_interpolation_have_distinct_kinds() {
        let text = "const x = `hello ${42 + value} tail`;";
        for language in [
            Language::JavaScript,
            Language::Jsx,
            Language::TypeScript,
            Language::Tsx,
        ] {
            let spans = Engine::new(text.into(), language)
                .unwrap()
                .highlight(0..text.len());
            for (token, expected) in [
                ("hello", Kind::String),
                ("42", Kind::Number),
                ("+", Kind::Operator),
                ("value", Kind::Variable),
                ("tail", Kind::String),
            ] {
                let at = text.find(token).unwrap();
                assert!(
                    spans
                        .iter()
                        .any(|s| s.range.contains(&at) && s.kind == expected),
                    "{language:?}, {token}: {spans:?}"
                );
            }
        }
    }

    /// The spans of a whole text. A busy machine can spend the budget,
    /// which falls back for that request, so ask again.
    fn ready(engine: &mut Engine, len: usize) -> Vec<Span> {
        for _ in 0..50 {
            if let Outcome::Ready(spans) = engine.highlight_outcome(0..len) {
                return spans;
            }
        }
        panic!("highlighting kept falling back");
    }

    #[test]
    fn randomized_incremental_matches_fresh() {
        let mut seed = 47_u64;
        for &(language, original) in CASES {
            let mut text = original.to_string();
            let mut engine = Engine::new(text.clone(), language).unwrap();
            for _ in 0..24 {
                let _ = engine.highlight(0..text.len());
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let boundaries: Vec<_> = text
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain(std::iter::once(text.len()))
                    .collect();
                let index =
                    usize::try_from(seed % u64::try_from(boundaries.len()).unwrap()).unwrap();
                let start = boundaries[index];
                let end = boundaries
                    [(index + usize::try_from(seed % 3).unwrap()).min(boundaries.len() - 1)];
                let inserted =
                    ["", "α", "\n", "/*", "`", "42"][usize::try_from((seed >> 32) % 6).unwrap()];
                engine.edit(Edit::new(&text, start..end, inserted));
                text.replace_range(start..end, inserted);
                let actual = ready(&mut engine, text.len());
                let expected = ready(
                    &mut Engine::new(text.clone(), language).unwrap(),
                    text.len(),
                );
                assert_eq!(actual, expected, "{language:?}: {text:?}");
            }
        }
    }

    #[test]
    fn a_parse_slower_than_the_viewport_budget_still_highlights() {
        // grow a Rust file until its first parse alone outlasts BUDGET,
        // as a 1 MiB file does on a busy machine.
        let unit = "fn compute(value: usize) -> usize {\n    let next = value + 42;\n    next\n}\n";
        let mut text = unit.repeat(256);
        loop {
            let mut probe = Engine::new(text.clone(), Language::Rust).unwrap();
            let start = Instant::now();
            assert!(probe.parse(Instant::now() + PARSE_BUDGET));
            if start.elapsed() > BUDGET * 3 / 2 {
                break;
            }
            text = text.repeat(2);
        }
        let mut engine = Engine::new(text, Language::Rust).unwrap();
        assert!(
            matches!(engine.highlight_outcome(0..4096), Outcome::Ready(spans) if !spans.is_empty()),
            "a slow first parse must not leave the file plain"
        );
    }

    #[test]
    #[ignore = "manual raw engine timing, run with --ignored --nocapture"]
    fn raw_parse_timing() {
        for &(language, sample) in CASES {
            let text = sample.repeat(1000);
            let start = Instant::now();
            let mut engine = Engine::new(text.clone(), language).unwrap();
            let initialization = start.elapsed();
            let start = Instant::now();
            let outcome = engine.highlight_outcome(0..sample.len());
            eprintln!(
                "{language:?}: {} bytes, init {initialization:?}, highlight {:?}, {outcome:?}",
                text.len(),
                start.elapsed(),
            );
        }
    }
}
