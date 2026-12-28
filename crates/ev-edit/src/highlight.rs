//! Syntax highlighting with tree-sitter: languages, roles, a standalone
//! block API, and the incremental highlighter the editor uses.
//!
//! # Roles
//!
//! Captures of a grammar's highlight query map to a small set of
//! [`Role`]s; the palette ([`crate::palette`]) gives each a color in each
//! theme, so a theme switch rebuilds no chunk. Where captures overlap, the
//! narrowest node wins, and a later query pattern breaks ties, as in the old
//! editor.
//!
//! # Blocks
//!
//! [`highlight_block`] colors one fenced code block: it parses `text` as
//! `language` and returns sorted, non-overlapping byte spans. It owns
//! everything it uses (a thread-local parser, a shared compiled query), so
//! the feed calls it from a prepare thread; it never blocks on the UI.
//!
//! # The incremental highlighter
//!
//! The editor owns a [`Highlighter`]: a worker thread with the tree-sitter
//! tree, the parser, and the spans of a window of lines around the view.
//! The UI thread hands it a snapshot of the text, the edits since the last
//! hand-over (the buffer's [`Change`] log), and the lines it wants
//! ([`Highlighter::update`]); the call returns at once. The worker edits its
//! tree, reparses incrementally, finds the lines whose structure changed
//! (tree-sitter's changed ranges plus the edited lines) and runs the query
//! over those lines only. It publishes a [`Spans`] value with the revision
//! it describes and wakes the UI thread. The view takes the newest value
//! ([`Highlighter::take`]), shifts it through the changes made since its
//! revision ([`SpanStore::apply`]), and draws it; until a value arrives the
//! view draws the previous spans, shifted the same way, so typing never
//! flashes plain text.
//!
//! Limits: a text over [`MAX_PARSE_BYTES`] is not parsed; a line over
//! [`MAX_LINE_BYTES`] is not colored; Markdown re-spans its whole window
//! on each edit because the inline grammar's ranges move with the blocks.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ev_host::Waker;
use tree_sitter::{InputEdit, Parser, Query, QueryCursor, StreamingIterator, TextProvider, Tree};

use crate::buffer::{Change, Snapshot};

/// Texts above this size are shown without color: parsing them is the
/// worker's job, and it should not take seconds.
pub const MAX_PARSE_BYTES: usize = 8 << 20;
/// Lines above this size are shown without color.
pub const MAX_LINE_BYTES: usize = 256 << 10;
/// Lines of context the worker colors around the view on each side.
pub const MARGIN_LINES: usize = 120;
/// Bounds one query over a run of lines.
const MAX_CAPTURES: usize = 200_000;

/// A language the editor colors.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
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
    /// The language of a file by its name, and for a script by its
    /// `#!` line (`text` is the file's start).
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

    /// The language a code fence names (`rust`, `rs`, `sh`, ...), ignoring
    /// ASCII case. Anything else, an empty name included, is `None`.
    pub fn from_fence(fence: &str) -> Option<Self> {
        const ALIASES: &[(&str, Language)] = &[
            ("rust", Language::Rust),
            ("rs", Language::Rust),
            ("python", Language::Python),
            ("py", Language::Python),
            ("python3", Language::Python),
            ("javascript", Language::JavaScript),
            ("js", Language::JavaScript),
            ("typescript", Language::TypeScript),
            ("ts", Language::TypeScript),
            ("shell", Language::Shell),
            ("shellscript", Language::Shell),
            ("bash", Language::Shell),
            ("zsh", Language::Shell),
            ("sh", Language::Shell),
            ("golang", Language::Go),
            ("go", Language::Go),
            ("json", Language::Json),
            ("yaml", Language::Yaml),
            ("yml", Language::Yaml),
            ("jsx", Language::Jsx),
            ("tsx", Language::Tsx),
            ("markdown", Language::Markdown),
            ("md", Language::Markdown),
        ];
        ALIASES
            .iter()
            .find_map(|&(alias, language)| fence.eq_ignore_ascii_case(alias).then_some(language))
    }

    /// A short lowercase name, for tests and status text.
    pub fn name(self) -> &'static str {
        match self {
            Self::Go => "go",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::Jsx => "jsx",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Shell => "shell",
            Self::Markdown => "markdown",
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::JavaScript | Self::Jsx => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::Yaml => tree_sitter_yaml::LANGUAGE.into(),
            Self::Shell => tree_sitter_bash::LANGUAGE.into(),
            Self::Markdown => tree_sitter_md::LANGUAGE.into(),
        }
    }

    fn query_source(self, inline: bool) -> String {
        let js = tree_sitter_javascript::HIGHLIGHT_QUERY;
        let jsx = tree_sitter_javascript::JSX_HIGHLIGHT_QUERY;
        let ts = tree_sitter_typescript::HIGHLIGHTS_QUERY;
        if inline {
            return tree_sitter_md::HIGHLIGHT_QUERY_INLINE.into();
        }
        match self {
            Self::JavaScript => js.into(),
            Self::Jsx => format!("{js}\n{jsx}"),
            Self::TypeScript => format!("{js}\n{ts}"),
            Self::Tsx => format!("{js}\n{jsx}\n{ts}"),
            Self::Go => tree_sitter_go::HIGHLIGHTS_QUERY.into(),
            Self::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            // the grammar calls its word operators operators
            Self::Python => format!(
                "{}\n[\"and\" \"in\" \"is\" \"not\" \"or\" \"is not\" \"not in\"] @keyword",
                tree_sitter_python::HIGHLIGHTS_QUERY
            ),
            Self::Json => tree_sitter_json::HIGHLIGHTS_QUERY.into(),
            Self::Yaml => tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
            Self::Shell => tree_sitter_bash::HIGHLIGHT_QUERY.into(),
            Self::Markdown => tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
        }
    }
}

/// What a span is, for coloring. Plain text (variables, identifiers) has no
/// role.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Role {
    Comment,
    String,
    Keyword,
    Number,
    Type,
    Function,
    Constant,
    Property,
    Operator,
    Punctuation,
    /// Markdown headings.
    Heading,
    /// Markdown emphasis, strong text and strikethrough.
    Emphasis,
    /// Markdown links and URIs.
    Link,
}

impl Role {
    /// Every role, in palette order.
    pub const ALL: [Role; 13] = [
        Role::Comment,
        Role::String,
        Role::Keyword,
        Role::Number,
        Role::Type,
        Role::Function,
        Role::Constant,
        Role::Property,
        Role::Operator,
        Role::Punctuation,
        Role::Heading,
        Role::Emphasis,
        Role::Link,
    ];

    fn capture(name: &str) -> Option<Self> {
        const CAPTURES: &[(&str, Role)] = &[
            ("comment", Role::Comment),
            ("string", Role::String),
            ("character", Role::String),
            ("escape", Role::String),
            ("keyword", Role::Keyword),
            ("boolean", Role::Keyword),
            ("conditional", Role::Keyword),
            ("repeat", Role::Keyword),
            ("exception", Role::Keyword),
            ("include", Role::Keyword),
            ("number", Role::Number),
            ("float", Role::Number),
            ("type", Role::Type),
            ("constructor", Role::Type),
            ("function", Role::Function),
            ("method", Role::Function),
            ("constant", Role::Constant),
            ("property", Role::Property),
            ("attribute", Role::Property),
            ("tag", Role::Property),
            ("operator", Role::Operator),
            ("punctuation", Role::Punctuation),
        ];
        if name == "constant.numeric" || name.starts_with("constant.numeric.") {
            return Some(Self::Number);
        }
        let mut parts = name.split('.');
        let prefix = parts.next()?;
        if matches!(prefix, "text" | "markup") {
            return match parts.next()? {
                "title" | "heading" => Some(Self::Heading),
                "literal" | "raw" => Some(Self::String),
                "uri" | "reference" | "link" => Some(Self::Link),
                "emphasis" | "strong" | "strike" | "strikethrough" => Some(Self::Emphasis),
                _ => None,
            };
        }
        CAPTURES
            .iter()
            .find(|(n, _)| *n == prefix)
            .map(|(_, role)| *role)
    }
}

/// A colored byte range of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Byte offsets.
    pub range: Range<usize>,
    /// What it is.
    pub role: Role,
}

/// A colored byte range of one line, relative to the line's start.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LineSpan {
    /// First byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
    /// What it is.
    pub role: Role,
}

// --- queries and parsers ---

type Compiled = ((Language, bool), Option<Arc<Query>>);

/// A grammar's highlight query, compiled once per process: compiling the
/// Rust query took 11 ms of every open in the old editor.
fn query(language: Language, inline: bool) -> Option<Arc<Query>> {
    static QUERIES: Mutex<Vec<Compiled>> = Mutex::new(Vec::new());
    let mut queries = QUERIES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, q)) = queries.iter().find(|(k, _)| *k == (language, inline)) {
        return q.clone();
    }
    let grammar = if inline {
        tree_sitter_md::INLINE_LANGUAGE.into()
    } else {
        language.grammar()
    };
    let q = Query::new(&grammar, &language.query_source(inline))
        .ok()
        .map(Arc::new);
    queries.push(((language, inline), q.clone()));
    q
}

fn new_parser(language: Language, inline: bool) -> Option<Parser> {
    let mut parser = Parser::new();
    let grammar = if inline {
        tree_sitter_md::INLINE_LANGUAGE.into()
    } else {
        language.grammar()
    };
    parser.set_language(&grammar).ok()?;
    Some(parser)
}

/// One grammar's parser, tree and query.
struct Syntax {
    parser: Parser,
    query: Arc<Query>,
    tree: Option<Tree>,
}

impl Syntax {
    fn new(language: Language, inline: bool) -> Option<Self> {
        Some(Self {
            parser: new_parser(language, inline)?,
            query: query(language, inline)?,
            tree: None,
        })
    }

    fn parse(&mut self, text: &Snapshot) -> bool {
        let tree = self.parser.parse_with_options(
            &mut |offset, _| text.bytes_from(offset),
            self.tree.as_ref(),
            None,
        );
        if let Some(t) = tree {
            self.tree = Some(t);
            true
        } else {
            self.parser.reset();
            self.tree = None;
            false
        }
    }

    /// The captures that touch `range`.
    fn captures(&self, text: &Snapshot, range: Range<usize>, out: &mut Vec<Capture>) {
        let Some(tree) = &self.tree else { return };
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(range.clone());
        cursor.set_match_limit(4096);
        let mut matches = cursor.matches(&self.query, tree.root_node(), Text(text));
        while let Some(m) = matches.next() {
            for c in m.captures {
                let name = self.query.capture_names()[c.index as usize];
                if let Some(capture) = Capture::new(c.node, name, &range, m.pattern_index) {
                    out.push(capture);
                }
            }
            if out.len() >= MAX_CAPTURES {
                return;
            }
        }
    }
}

/// Node text for query predicates, read from the snapshot.
struct Text<'a>(&'a Snapshot);

impl<'a> TextProvider<Cow<'a, [u8]>> for Text<'a> {
    type I = std::iter::Once<Cow<'a, [u8]>>;

    fn text(&mut self, node: tree_sitter::Node) -> Self::I {
        let snapshot: &'a Snapshot = self.0;
        std::iter::once(match snapshot.slice(node.byte_range()) {
            Cow::Borrowed(text) => Cow::Borrowed(text.as_bytes()),
            Cow::Owned(text) => Cow::Owned(text.into_bytes()),
        })
    }
}

struct Capture {
    range: Range<usize>,
    /// `None` for `@none`, which keeps fenced code uncolored.
    role: Option<Role>,
    priority: usize,
    width: usize,
}

impl Capture {
    fn new(
        node: tree_sitter::Node<'_>,
        name: &str,
        viewport: &Range<usize>,
        priority: usize,
    ) -> Option<Self> {
        let role = match node.kind() {
            "integer_literal" | "float_literal" if name == "constant.builtin" => Some(Role::Number),
            _ => Role::capture(name),
        };
        if role.is_none() && name != "none" {
            return None;
        }
        let source = node.byte_range();
        let range = source.start.max(viewport.start)..source.end.min(viewport.end);
        (range.start < range.end).then_some(Self {
            range,
            role,
            priority,
            width: source.len(),
        })
    }
}

/// Sweeps overlapping captures into sorted, disjoint spans: the narrowest
/// capture wins, a later pattern breaks ties.
fn normalize(captures: &[Capture]) -> Vec<Span> {
    let mut events: Vec<(usize, bool, usize)> = Vec::with_capacity(captures.len() * 2);
    for (i, c) in captures.iter().enumerate() {
        events.push((c.range.start, true, i));
        events.push((c.range.end, false, i));
    }
    events.sort_unstable();
    let mut active: BTreeSet<(usize, std::cmp::Reverse<usize>, usize)> = BTreeSet::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut previous = 0;
    for (offset, start, i) in events {
        if offset > previous
            && let Some(&(_, _, winner)) = active.first()
            && let Some(role) = captures[winner].role
        {
            push_span(&mut spans, previous..offset, role);
        }
        let c = &captures[i];
        let key = (c.width, std::cmp::Reverse(c.priority), i);
        if start {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = offset;
    }
    spans
}

fn push_span(spans: &mut Vec<Span>, range: Range<usize>, role: Role) {
    if let Some(last) = spans.last_mut()
        && last.role == role
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    spans.push(Span { range, role });
}

/// Markdown's inline grammar is a second pass over the `inline` nodes of
/// the block tree that touch `range`.
fn inline_ranges(tree: &Tree, range: &Range<usize>) -> Vec<tree_sitter::Range> {
    let mut ranges = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let overlaps = node.start_byte() < range.end && node.end_byte() > range.start;
        if overlaps && node.kind() == "inline" {
            ranges.push(node.range());
        } else if overlaps && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return ranges;
            }
        }
    }
}

/// The two parsers of a language: the block grammar, and for Markdown the
/// inline one.
struct Parsed {
    language: Language,
    block: Syntax,
    inline: Option<Syntax>,
}

impl Parsed {
    fn new(language: Language) -> Option<Self> {
        Some(Self {
            language,
            block: Syntax::new(language, false)?,
            inline: if language == Language::Markdown {
                Syntax::new(language, true)
            } else {
                None
            },
        })
    }

    /// Spans over `range`, sorted and disjoint. The tree must be current.
    fn spans(&mut self, text: &Snapshot, range: Range<usize>) -> Vec<Span> {
        let mut captures = Vec::new();
        self.block.captures(text, range.clone(), &mut captures);
        if let (Some(inline), Some(tree)) = (&mut self.inline, &self.block.tree) {
            let ranges = inline_ranges(tree, &range);
            if !ranges.is_empty() {
                inline.tree = None;
                if inline.parser.set_included_ranges(&ranges).is_ok() && inline.parse(text) {
                    inline.captures(text, range, &mut captures);
                }
            }
        }
        normalize(&captures)
    }
}

thread_local! {
    /// Parsers of this thread, so a prepare thread builds each once.
    static BLOCK_PARSERS: RefCell<Vec<Parsed>> = const { RefCell::new(Vec::new()) };
}

/// Colors a block of code, for the feed's code fences and the preview.
///
/// `fence` is the fence's language (`rust`, `py`, `sh`, ...); an unknown or
/// empty name gives no spans. The result is sorted and non-overlapping, in
/// bytes of `text`. It reads only its arguments and thread-local state, so a
/// prepare thread may call it.
pub fn highlight_block(fence: &str, text: &str) -> Vec<Span> {
    match Language::from_fence(fence) {
        Some(language) => highlight_language(language, text),
        None => Vec::new(),
    }
}

/// Like [`highlight_block`] for a known language.
pub fn highlight_language(language: Language, text: &str) -> Vec<Span> {
    if text.is_empty() || text.len() > MAX_PARSE_BYTES {
        return Vec::new();
    }
    let snapshot = Snapshot::from_text(text);
    BLOCK_PARSERS.with(|cell| {
        let mut parsers = cell.borrow_mut();
        let at = if let Some(at) = parsers.iter().position(|p| p.language == language) {
            at
        } else {
            let Some(p) = Parsed::new(language) else {
                return Vec::new();
            };
            parsers.push(p);
            parsers.len() - 1
        };
        let parsed = &mut parsers[at];
        // a block is parsed from scratch every time
        parsed.block.tree = None;
        if !parsed.block.parse(&snapshot) {
            return Vec::new();
        }
        parsed.spans(&snapshot, 0..snapshot.len())
    })
}

// --- spans per line ---

/// What the store knows about one line.
#[derive(Clone, Debug, Default)]
struct Entry {
    spans: Option<Arc<[LineSpan]>>,
    /// The line changed since its spans were computed, or never had any.
    stale: bool,
    /// Changes whenever the line's spans do: a view compares it to know
    /// whether what it built for the line is current.
    stamp: u64,
}

/// A stamp no other entry has.
fn next_stamp() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The spans of a window of lines, shifted through edits as they happen.
#[derive(Clone, Debug, Default)]
pub struct SpanStore {
    first: usize,
    lines: Vec<Entry>,
}

const NO_SPANS: &[LineSpan] = &[];

impl SpanStore {
    /// The lines the store covers.
    pub fn window(&self) -> Range<usize> {
        self.first..self.first + self.lines.len()
    }

    /// The spans of `line`, or none for a line outside the window or not
    /// colored (yet).
    pub fn line(&self, line: usize) -> &[LineSpan] {
        line.checked_sub(self.first)
            .and_then(|i| self.lines.get(i))
            .and_then(|e| e.spans.as_deref())
            .unwrap_or(NO_SPANS)
    }

    /// The stamp of `line`'s spans; 0 for a line without any. It changes
    /// whenever the spans of the line do.
    pub fn stamp(&self, line: usize) -> u64 {
        line.checked_sub(self.first)
            .and_then(|i| self.lines.get(i))
            .filter(|e| e.spans.is_some())
            .map_or(0, |e| e.stamp)
    }

    /// Whether the store holds spans for `line`.
    pub fn has(&self, line: usize) -> bool {
        line.checked_sub(self.first)
            .and_then(|i| self.lines.get(i))
            .is_some_and(|e| e.spans.is_some())
    }

    /// Shifts the store through one edit of the text: lines after it move,
    /// the lines it touched keep the spans outside the edited bytes, shifted,
    /// and are marked stale.
    pub fn apply(&mut self, ch: &Change) {
        let l0 = ch.line;
        let l1 = l0 + ch.removed_lines;
        let end = self.first + self.lines.len();
        if l0 >= end {
            return;
        }
        let new_n = ch.inserted_lines + 1;
        if l1 < self.first {
            // wholly above the window: the window moves with the lines
            self.first = self.first + ch.inserted_lines - ch.removed_lines;
            return;
        }
        if l0 < self.first {
            // straddles the window's start: not worth keeping
            self.lines.clear();
            return;
        }
        let i0 = l0 - self.first;
        let i1 = (l1 - self.first).min(self.lines.len() - 1);
        let reaches_end = l1 - self.first >= self.lines.len();
        let (start_col, old_end_col, new_end_col) =
            (ch.start_point.column, ch.old_end.column, ch.new_end.column);
        let head = prefix(self.lines[i0].spans.as_deref(), start_col);
        let tail = if reaches_end {
            None
        } else {
            self.lines[i1]
                .spans
                .as_deref()
                .map(|s| suffix(s, old_end_col, new_end_col))
        };
        let mut replacement = vec![
            Entry {
                spans: None,
                stale: true,
                stamp: 0
            };
            new_n
        ];
        if new_n == 1 {
            let mut all = head.unwrap_or_default();
            // a single line keeps both ends; the middle is the new text
            let mut tail = tail.unwrap_or_default();
            all.append(&mut tail);
            if !all.is_empty() || self.lines[i0].spans.is_some() {
                replacement[0].spans = Some(all.into());
            }
        } else {
            replacement[0].spans = head.map(Into::into);
            replacement[new_n - 1].spans = tail.map(Into::into);
        }
        for e in &mut replacement {
            e.stamp = next_stamp();
        }
        self.lines.splice(i0..=i1, replacement);
    }

    /// Moves the window to `window`, keeping the lines both cover.
    fn retarget(&mut self, window: Range<usize>) {
        let mut lines = vec![
            Entry {
                spans: None,
                stale: true,
                stamp: 0
            };
            window.len()
        ];
        let old = self.window();
        for line in window.start.max(old.start)..window.end.min(old.end) {
            lines[line - window.start] = self.lines[line - old.start].clone();
        }
        self.first = window.start;
        self.lines = lines;
    }
}

/// The spans of a line that end at or before `col`, and the part of one that
/// crosses it, clipped; `None` for a line that had none.
fn prefix(spans: Option<&[LineSpan]>, col: usize) -> Option<Vec<LineSpan>> {
    let spans = spans?;
    let col = u32::try_from(col).unwrap_or(u32::MAX);
    Some(
        spans
            .iter()
            .filter(|s| s.start < col)
            .map(|s| LineSpan {
                end: s.end.min(col),
                ..*s
            })
            .collect(),
    )
}

/// The spans of a line that start at or after `old`, moved to start at
/// `new` instead.
fn suffix(spans: &[LineSpan], old: usize, new: usize) -> Vec<LineSpan> {
    let (old, new) = (
        i64::try_from(old).unwrap_or(i64::MAX),
        i64::try_from(new).unwrap_or(i64::MAX),
    );
    spans
        .iter()
        .filter(|s| i64::from(s.start) >= old)
        .map(|s| LineSpan {
            start: u32::try_from(i64::from(s.start) - old + new).unwrap_or(0),
            end: u32::try_from(i64::from(s.end) - old + new).unwrap_or(0),
            role: s.role,
        })
        .collect()
}

/// What the worker published: the spans of a window, as of a revision.
#[derive(Clone, Debug, Default)]
pub struct Spans {
    /// The buffer revision the spans describe.
    pub revision: u64,
    /// The spans.
    pub store: SpanStore,
}

/// Counters of the worker's last pass.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Lines the query ran over in the last pass.
    pub lines_respanned: usize,
    /// Time from the request to the spans being published.
    pub lag: Duration,
    /// Time of the parse alone.
    pub parse: Duration,
    /// Passes since the start.
    pub passes: u64,
    /// Whether the last parse was a first one (no tree to edit).
    pub full_parse: bool,
}

// --- the engine ---

/// The synchronous core of the highlighter: the thread runs it, the tests
/// call it.
pub struct Engine {
    parsed: Option<Parsed>,
    store: SpanStore,
    revision: Option<u64>,
}

impl Engine {
    /// An engine for `language`; `None` when its grammar cannot load.
    pub fn new(language: Language) -> Option<Self> {
        Some(Self {
            parsed: Some(Parsed::new(language)?),
            store: SpanStore::default(),
            revision: None,
        })
    }

    /// Brings the spans up to date with `text` (revision `revision`) given
    /// the `changes` since the last call (`None`: unknown, start over), for
    /// the lines `window`. Returns what was published.
    pub fn sync(
        &mut self,
        text: &Snapshot,
        revision: u64,
        changes: Option<&[Change]>,
        window: Range<usize>,
    ) -> (Spans, Stats) {
        let started = Instant::now();
        let mut stats = Stats::default();
        let Some(parsed) = &mut self.parsed else {
            return (Spans::default(), stats);
        };
        let lines = text.line_count();
        let window = window.start.min(lines)..window.end.min(lines);
        if text.len() > MAX_PARSE_BYTES {
            self.store = SpanStore::default();
            self.revision = Some(revision);
            return (
                Spans {
                    revision,
                    store: SpanStore::default(),
                },
                stats,
            );
        }
        let mut old_tree = None;
        match changes {
            Some(changes) if parsed.block.tree.is_some() && self.revision.is_some() => {
                for ch in changes {
                    if let Some(tree) = &mut parsed.block.tree {
                        tree.edit(&input_edit(ch));
                    }
                    self.store.apply(ch);
                }
                old_tree.clone_from(&parsed.block.tree);
            }
            _ => {
                parsed.block.tree = None;
                self.store = SpanStore::default();
                stats.full_parse = true;
            }
        }
        let t = Instant::now();
        if !parsed.block.parse(text) {
            self.store = SpanStore::default();
        }
        stats.parse = t.elapsed();
        self.revision = Some(revision);
        self.store.retarget(window.clone());
        // lines whose structure changed under the edits
        let markdown = parsed.language == Language::Markdown;
        if let (Some(old), Some(new)) = (&old_tree, &parsed.block.tree) {
            for r in old.changed_ranges(new) {
                let (a, b) = (r.start_point.row, r.end_point.row);
                for line in a.max(window.start)..(b + 1).min(window.end) {
                    self.store.lines[line - window.start].stale = true;
                }
            }
        }
        if markdown {
            for e in &mut self.store.lines {
                e.stale = true;
            }
        }
        stats.lines_respanned = self.respan(text);
        stats.lag = started.elapsed();
        (
            Spans {
                revision,
                store: self.store.clone(),
            },
            stats,
        )
    }

    /// Runs the query over the stale lines of the window, a run at a time.
    fn respan(&mut self, text: &Snapshot) -> usize {
        let Some(parsed) = &mut self.parsed else {
            return 0;
        };
        if parsed.block.tree.is_none() {
            return 0;
        }
        let first = self.store.first;
        let mut done = 0;
        let mut row0 = 0;
        while row0 < self.store.lines.len() {
            if !self.store.lines[row0].stale {
                row0 += 1;
                continue;
            }
            let mut row1 = row0;
            while row1 < self.store.lines.len() && self.store.lines[row1].stale {
                row1 += 1;
            }
            let (line_a, line_b) = (first + row0, first + row1);
            let from = text.line_start(line_a);
            let to = text.line_start(line_b);
            let spans = parsed.spans(text, from..to);
            let mut at = 0;
            for line in line_a..line_b {
                let start = text.line_start(line);
                let end = text.line_end(line);
                let entry = &mut self.store.lines[line - first];
                entry.stale = false;
                if end - start > MAX_LINE_BYTES {
                    entry.spans = None;
                    continue;
                }
                while at < spans.len() && spans[at].range.end <= start {
                    at += 1;
                }
                let mut out = Vec::new();
                let mut next = at;
                while next < spans.len() && spans[next].range.start < end {
                    let s = &spans[next];
                    let lo = s.range.start.max(start);
                    let hi = s.range.end.min(end);
                    if lo < hi {
                        out.push(LineSpan {
                            start: u32::try_from(lo - start).unwrap_or(u32::MAX),
                            end: u32::try_from(hi - start).unwrap_or(u32::MAX),
                            role: s.role,
                        });
                    }
                    next += 1;
                }
                let new: Arc<[LineSpan]> = out.into();
                if entry.spans.as_deref() != Some(&*new) {
                    entry.stamp = next_stamp();
                    entry.spans = Some(new);
                }
                done += 1;
            }
            row0 = row1;
        }
        done
    }
}

fn input_edit(ch: &Change) -> InputEdit {
    let p = |p: crate::buffer::Point| tree_sitter::Point::new(p.row, p.column);
    InputEdit {
        start_byte: ch.start,
        old_end_byte: ch.start + ch.removed,
        new_end_byte: ch.start + ch.inserted,
        start_position: p(ch.start_point),
        old_end_position: p(ch.old_end),
        new_end_position: p(ch.new_end),
    }
}

// --- the thread ---

/// What the UI thread asks of the worker; later asks replace earlier ones.
struct Request {
    text: Snapshot,
    revision: u64,
    /// Changes since the worker's last pass, or `None` to start over.
    changes: Option<Vec<Change>>,
    window: Range<usize>,
    at: Instant,
}

struct Shared {
    request: Mutex<Option<Request>>,
    wake: Condvar,
    out: Mutex<Option<Spans>>,
    stats: Mutex<Stats>,
    stop: AtomicBool,
    passes: AtomicU64,
    waker: Mutex<Option<Waker>>,
    #[cfg(test)]
    before_wait: Mutex<Option<Gate>>,
    /// A test holds the worker after it took a request and before it
    /// parses: it waits at the first barrier, then at the second.
    #[cfg(test)]
    gate: Mutex<Option<Arc<(std::sync::Barrier, std::sync::Barrier)>>>,
}

impl Shared {
    fn stop(&self) {
        // synchronize with the stop check before waiting, or a notify can be lost.
        let mut slot = self.request.lock().unwrap_or_else(PoisonError::into_inner);
        self.stop.store(true, Ordering::Relaxed);
        *slot = None;
        self.wake.notify_one();
    }
}

/// The highlighter of one open file: a worker thread plus the handles the
/// UI thread uses. Dropping it stops the thread.
pub struct Highlighter {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    language: Language,
    /// The revision the worker was last told about, for the change log.
    told: Option<u64>,
}

#[cfg(test)]
type Gate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

#[cfg(test)]
std::thread_local! {
    static INIT_GATE: std::cell::RefCell<Option<Gate>> = const { std::cell::RefCell::new(None) };
    static WAIT_GATE: std::cell::RefCell<Option<Gate>> = const { std::cell::RefCell::new(None) };
}

impl Highlighter {
    /// A worker for `language`. `waker` is called after each publish.
    pub fn new(language: Language, waker: Option<Waker>) -> Option<Self> {
        #[cfg(test)]
        let gate = INIT_GATE.with(std::cell::RefCell::take);
        let shared = Arc::new(Shared {
            request: Mutex::new(None),
            wake: Condvar::new(),
            out: Mutex::new(None),
            stats: Mutex::new(Stats::default()),
            stop: AtomicBool::new(false),
            passes: AtomicU64::new(0),
            waker: Mutex::new(waker),
            #[cfg(test)]
            gate: Mutex::new(None),
            #[cfg(test)]
            before_wait: Mutex::new(WAIT_GATE.with(std::cell::RefCell::take)),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("ev-edit-highlight".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some((entered, release)) = gate {
                    entered.send(()).unwrap();
                    release.recv().unwrap();
                }
                if worker.stop.load(Ordering::Relaxed) {
                    return;
                }
                let Some(mut engine) = Engine::new(language) else {
                    worker.stop();
                    return;
                };
                loop {
                    let request = {
                        let mut slot = worker
                            .request
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if worker.stop.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Some(r) = slot.take() {
                                break r;
                            }
                            #[cfg(test)]
                            if let Some((entered, release)) =
                                worker.before_wait.lock().unwrap().take()
                            {
                                entered.send(()).unwrap();
                                release.recv().unwrap();
                            }
                            slot = worker
                                .wake
                                .wait(slot)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    #[cfg(test)]
                    {
                        let gate = worker
                            .gate
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .clone();
                        if let Some(gate) = gate {
                            gate.0.wait();
                            gate.1.wait();
                        }
                    }
                    let (spans, mut stats) = engine.sync(
                        &request.text,
                        request.revision,
                        request.changes.as_deref(),
                        request.window.clone(),
                    );
                    stats.lag = request.at.elapsed();
                    stats.passes = worker.passes.fetch_add(1, Ordering::Relaxed) + 1;
                    *worker.stats.lock().unwrap_or_else(PoisonError::into_inner) = stats;
                    *worker.out.lock().unwrap_or_else(PoisonError::into_inner) = Some(spans);
                    if let Some(w) = worker
                        .waker
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .as_ref()
                    {
                        w.wake();
                    }
                }
            })
            .ok()?;
        Some(Self {
            shared,
            thread: Some(thread),
            language,
            told: None,
        })
    }

    /// The language the worker parses.
    pub fn language(&self) -> Language {
        self.language
    }

    pub(crate) fn stopped(&self) -> bool {
        self.shared.stop.load(Ordering::Relaxed)
    }

    /// Hands the worker the text and what changed since the last call.
    /// `changes` is the buffer's log since [`Highlighter::told`], or `None`
    /// when it no longer reaches back. Returns at once.
    pub fn update(
        &mut self,
        text: Snapshot,
        revision: u64,
        changes: Option<Vec<Change>>,
        window: Range<usize>,
    ) {
        let mut slot = self
            .shared
            .request
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.stopped() {
            return;
        }
        // a request the worker has not taken yet is merged into this one
        let changes = match (slot.take(), changes) {
            (Some(prev), Some(mut now)) => prev.changes.map(|mut c| {
                c.append(&mut now);
                c
            }),
            (None, now) => now,
            (Some(_), None) => None,
        };
        *slot = Some(Request {
            text,
            revision,
            changes,
            window,
            at: Instant::now(),
        });
        self.told = Some(revision);
        drop(slot);
        self.shared.wake.notify_one();
    }

    /// The revision the worker was last told, if any.
    pub fn told(&self) -> Option<u64> {
        self.told
    }

    /// The lines the published spans cover, without taking them; `None`
    /// when nothing new arrived.
    pub fn pending_window(&self) -> Option<Range<usize>> {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|s| s.store.window())
    }

    /// The newest published spans, once; `None` when nothing new arrived.
    pub fn take(&self) -> Option<Spans> {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// What the worker's last pass did.
    pub fn stats(&self) -> Stats {
        *self
            .shared
            .stats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Passes the worker has completed.
    pub fn passes(&self) -> u64 {
        self.shared.passes.load(Ordering::Relaxed)
    }
}

impl Drop for Highlighter {
    fn drop(&mut self) {
        self.shared.stop();
        if let Some(t) = self.thread.take() {
            // the worker may be mid-parse; do not make the UI thread wait
            drop(t);
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::assert_is_empty,
    clippy::type_complexity,
    clippy::format_collect,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;

    fn has(spans: &[Span], text: &str, token: &str, role: Role) -> bool {
        let start = text.find(token).unwrap();
        spans
            .iter()
            .any(|s| s.role == role && s.range.start <= start && s.range.end >= start + token.len())
    }

    #[test]
    fn retirement_cannot_miss_an_idle_worker() {
        use std::sync::mpsc;
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        WAIT_GATE.with(|slot| *slot.borrow_mut() = Some((entered, resume)));
        let mut h = Highlighter::new(Language::Rust, None).unwrap();
        let shared = Arc::clone(&h.shared);
        let worker = h.thread.take().unwrap();
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let (closed, done) = mpsc::channel();
        let close = std::thread::spawn(move || {
            drop(h);
            closed.send(()).unwrap();
        });
        let _ = done.recv_timeout(Duration::from_millis(250));
        release.send(()).unwrap();
        close.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !worker.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let retired = worker.is_finished();
        {
            let _slot = shared.request.lock().unwrap();
            shared.wake.notify_all();
        }
        worker.join().unwrap();
        assert!(retired, "retirement notification was lost before wait");
    }

    #[test]
    fn closed_cold_worker_cannot_publish() {
        use std::sync::mpsc;
        let (entered, initializing) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (closed, handle) = mpsc::channel();
        let (wake, signaled) = mpsc::channel();
        let tab = std::thread::spawn(move || {
            INIT_GATE.with(|slot| *slot.borrow_mut() = Some((entered, resume)));
            let waker = Waker::new(
                Arc::new(AtomicBool::new(false)),
                Arc::new(move || {
                    wake.send(()).unwrap();
                }),
            );
            let mut h = Highlighter::new(Language::Rust, Some(waker)).unwrap();
            let buf = Buffer::new("fn retired() {}");
            h.update(buf.snapshot(), buf.revision(), None, 0..1);
            let shared = Arc::clone(&h.shared);
            let thread = h.thread.take().unwrap();
            drop(h);
            closed.send((shared, thread)).unwrap();
        });
        initializing.recv_timeout(Duration::from_secs(5)).unwrap();
        let closed = handle.recv_timeout(Duration::from_secs(1));
        let mut live = Highlighter::new(Language::Markdown, None).unwrap();
        let mut buf = Buffer::new("example");
        buf.replace(0..0, "# ");
        live.update(buf.snapshot(), buf.revision(), None, 0..1);
        release.send(()).unwrap();
        tab.join().unwrap();
        let (shared, thread) = closed.expect("close did not wait for initialization");
        thread.join().unwrap();
        assert!(shared.out.lock().unwrap().is_none());
        assert_eq!(shared.passes.load(Ordering::Relaxed), 0);
        assert!(signaled.try_recv().is_err());
        assert_eq!(wait_for(&live, buf.revision()).revision, buf.revision());
    }

    #[test]
    #[ignore = "manual headless timing, run one case per process"]
    fn open_frame_timing() {
        let path = std::env::var("EV_TEST_EDITOR_PATH").unwrap_or_else(|_| "cold.rs".into());
        let text = "// marker\n".repeat(1000);
        if std::env::var_os("EV_TEST_WARM").is_some() {
            Engine::new(Language::detect(&path, &text).unwrap()).unwrap();
        }
        let start = Instant::now();
        let mut rig = crate::testing::Rig::new(&path, &text, 800., 400.);
        assert!(rig.editor().stats().chunks_drawn > 0);
        let editable = start.elapsed().as_secs_f64() * 1e3;
        rig.press('i');
        rig.commit("x");
        assert!(rig.editor().dirty());
        let syntax = Language::detect(&path, &text).map(|_| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !rig.editor().highlighted() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_micros(200));
                rig.nudge();
            }
            start.elapsed().as_secs_f64() * 1e3
        });
        eprintln!("EDITOR_TIMING {editable:.3} {syntax:?}");
    }

    #[test]
    fn editor_accepts_input_while_syntax_initializes() {
        use crate::testing::Rig;
        use std::sync::mpsc;

        for (path, text) in [("a.rs", "fn example() {}"), ("a.md", "# Heading")] {
            let (entered, initializing) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let (drawn, frame) = mpsc::channel();
            let ui = std::thread::spawn(move || {
                INIT_GATE.with(|slot| *slot.borrow_mut() = Some((entered, resume)));
                let mut rig = Rig::new(path, text, 800., 400.);
                let plain = rig.editor().visible_lines().contains(&0)
                    && rig.editor().stats().chunks_drawn > 0
                    && !rig.editor().highlighted();
                rig.press('i');
                rig.commit("x");
                drawn
                    .send((plain, rig.editor().text(), rig.editor().dirty()))
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !rig.editor().highlighted() {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                    rig.nudge();
                }
            });
            initializing.recv_timeout(Duration::from_secs(5)).unwrap();
            let result = frame.recv_timeout(Duration::from_secs(1));
            release.send(()).unwrap();
            ui.join().unwrap();
            let (plain, draft, dirty) = result.expect("editable frame while init was held");
            assert!(plain && dirty);
            assert_eq!(draft, format!("x{text}"));
        }
    }

    #[test]
    fn every_bundled_language_colors_a_sample() {
        let cases: &[(Language, &str, &[(&str, Role)])] = &[
            (
                Language::Go,
                "package main\n// hi\nfunc f() string { return \"x\" }\n",
                &[
                    ("func", Role::Keyword),
                    ("// hi", Role::Comment),
                    ("\"x\"", Role::String),
                ],
            ),
            (
                Language::Rust,
                "fn main() { let n = 42; } // c\nstruct Foo;",
                &[
                    ("fn", Role::Keyword),
                    ("42", Role::Number),
                    ("// c", Role::Comment),
                ],
            ),
            (
                Language::Python,
                "def f():\n    for x in y: return 'a'  # c\n",
                &[
                    ("def", Role::Keyword),
                    ("in", Role::Keyword),
                    ("'a'", Role::String),
                    ("# c", Role::Comment),
                ],
            ),
            (
                Language::JavaScript,
                "const x = `hello ${42}`; // c\n",
                &[
                    ("const", Role::Keyword),
                    ("42", Role::Number),
                    ("// c", Role::Comment),
                ],
            ),
            (
                Language::Jsx,
                "const x = <div title=\"yes\" />;",
                &[("title", Role::Property), ("\"yes\"", Role::String)],
            ),
            (
                Language::TypeScript,
                "const x: string = `hello ${42}`;",
                &[("string", Role::Type), ("42", Role::Number)],
            ),
            (
                Language::Tsx,
                "const x = <div title=\"yes\" />;",
                &[("title", Role::Property)],
            ),
            (
                Language::Json,
                "{\"value\": 42, \"s\": \"t\"}",
                &[("42", Role::Number), ("\"t\"", Role::String)],
            ),
            (
                Language::Yaml,
                "# c\nvalue: 42\nname: hello\n",
                &[("42", Role::Number), ("# c", Role::Comment)],
            ),
            (
                Language::Shell,
                "# comment\necho \"hello\"\n",
                &[("# comment", Role::Comment), ("\"hello\"", Role::String)],
            ),
            (
                Language::Markdown,
                "# heading\n\n**strong** and `code`\n",
                &[("heading", Role::Heading), ("strong", Role::Emphasis)],
            ),
        ];
        for (language, text, expect) in cases {
            let spans = highlight_language(*language, text);
            assert!(!spans.is_empty(), "{language:?}");
            let mut end = 0;
            for s in &spans {
                assert!(s.range.start >= end && s.range.start < s.range.end);
                assert!(text.is_char_boundary(s.range.start) && text.is_char_boundary(s.range.end));
                end = s.range.end;
            }
            for (token, role) in *expect {
                assert!(
                    has(&spans, text, token, *role),
                    "{language:?} {token}: {spans:?}"
                );
            }
        }
    }

    #[test]
    fn fence_names_and_paths_pick_the_language() {
        for (fence, want) in [
            ("rust", Some(Language::Rust)),
            ("RS", Some(Language::Rust)),
            ("python3", Some(Language::Python)),
            ("zsh", Some(Language::Shell)),
            ("yml", Some(Language::Yaml)),
            ("", None),
            ("json ", None),
            ("unknown", None),
        ] {
            assert_eq!(Language::from_fence(fence), want, "{fence}");
        }
        assert_eq!(Language::detect("x.TSX", ""), Some(Language::Tsx));
        assert_eq!(
            Language::detect("run", "#!/usr/bin/env python3\n"),
            Some(Language::Python)
        );
        assert_eq!(Language::detect("a.txt", "prose"), None);
        assert!(highlight_block("nope", "fn main() {}").is_empty());
        assert!(!highlight_block("rust", "fn main() {}").is_empty());
    }

    #[test]
    fn highlight_block_is_usable_from_other_threads() {
        let handles: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| highlight_block("rust", "fn main() { let x = 1; }")))
            .collect();
        for h in handles {
            assert!(!h.join().unwrap().is_empty());
        }
    }

    /// The text of `n` lines of Rust.
    fn rust_lines(n: usize) -> String {
        (0..n)
            .map(|i| format!("fn f{i}(a: u32) -> u32 {{ a + {i} }} // line {i}\n"))
            .collect()
    }

    /// Per-line spans of a whole text, computed from scratch.
    fn fresh(text: &str, language: Language) -> Vec<Vec<LineSpan>> {
        let b = Buffer::new(text);
        let mut engine = Engine::new(language).unwrap();
        let n = b.line_count();
        let (spans, _) = engine.sync(&b.snapshot(), 0, None, 0..n);
        (0..n).map(|l| spans.store.line(l).to_vec()).collect()
    }

    #[test]
    fn an_edit_respans_only_the_affected_lines() {
        let text = rust_lines(2000);
        let mut b = Buffer::new(&text);
        let mut engine = Engine::new(Language::Rust).unwrap();
        let n = b.line_count();
        let (_, first) = engine.sync(&b.snapshot(), b.revision(), None, 0..n);
        assert!(first.full_parse);
        assert_eq!(first.lines_respanned, n);
        // type a character in the middle of line 1000
        let r = b.revision();
        let at = b.line_start(1000) + 3;
        b.replace(at..at, "x");
        let changes: Vec<Change> = b.changes_since(r).unwrap().copied().collect();
        let (spans, stats) = engine.sync(&b.snapshot(), b.revision(), Some(&changes), 0..n);
        assert!(!stats.full_parse);
        assert!(
            (1..=3).contains(&stats.lines_respanned),
            "respanned {}",
            stats.lines_respanned
        );
        // and the result equals a fresh highlight of the new text
        let want = fresh(&b.contents(), Language::Rust);
        for l in (0..n).step_by(13).chain([999, 1000, 1001]) {
            assert_eq!(spans.store.line(l), want[l].as_slice(), "line {l}");
        }
        // opening a block comment changes the lines after it, too
        let r = b.revision();
        let at = b.line_start(10);
        b.replace(at..at, "/* ");
        let changes: Vec<Change> = b.changes_since(r).unwrap().copied().collect();
        let (spans, stats) = engine.sync(&b.snapshot(), b.revision(), Some(&changes), 0..n);
        assert!(stats.lines_respanned > 100);
        let want = fresh(&b.contents(), Language::Rust);
        for l in (0..n).step_by(11) {
            assert_eq!(spans.store.line(l), want[l].as_slice(), "line {l}");
        }
    }

    #[test]
    fn the_store_shifts_through_edits_it_has_not_seen_computed() {
        let text = "let a = 1;\nlet b = 2;\nlet c = 3;\n";
        let mut b = Buffer::new(text);
        let mut engine = Engine::new(Language::Rust).unwrap();
        let (spans, _) = engine.sync(&b.snapshot(), 0, None, 0..4);
        let mut store = spans.store;
        let before = store.line(2).to_vec();
        assert!(!before.is_empty());
        let r = b.revision();
        b.replace(0..0, "// new\n// more\n");
        let changes: Vec<Change> = b.changes_since(r).unwrap().copied().collect();
        for c in &changes {
            store.apply(c);
        }
        // the old line 2 is line 4 now, with its spans
        assert_eq!(store.line(4), before.as_slice());
        // typing before a span on the same line moves the span
        let r = b.revision();
        let at = b.line_start(4);
        b.replace(at..at, "  ");
        for c in b.changes_since(r).unwrap() {
            store.apply(c);
        }
        let moved: Vec<_> = store.line(4).iter().map(|s| (s.start, s.end)).collect();
        let was: Vec<_> = before.iter().map(|s| (s.start + 2, s.end + 2)).collect();
        assert_eq!(moved, was);
    }

    #[test]
    fn the_worker_publishes_spans_and_wakes() {
        let text = rust_lines(300);
        let mut b = Buffer::new(&text);
        let mut h = Highlighter::new(Language::Rust, None).unwrap();
        let n = b.line_count();
        h.update(b.snapshot(), b.revision(), None, 0..n);
        let spans = wait_for(&h, b.revision());
        assert!(spans.store.has(0) && spans.store.has(299));
        let r = b.revision();
        let at = b.line_start(5) + 3;
        b.replace(at..at, "q");
        let changes = b.changes_since(r).map(|c| c.copied().collect());
        h.update(b.snapshot(), b.revision(), changes, 0..n);
        let spans = wait_for(&h, b.revision());
        assert_eq!(spans.revision, b.revision());
        assert!(h.stats().lines_respanned <= 3);
        assert!(!h.stats().full_parse);
    }

    fn wait_for(h: &Highlighter, revision: u64) -> Spans {
        let t = Instant::now();
        loop {
            if let Some(s) = h.take()
                && s.revision >= revision
            {
                return s;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "no spans arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A 1 MiB file parses on the worker: `update` and `take` return while
    /// the worker is held before the parse, so neither waits for it.
    #[test]
    fn a_mebibyte_parses_off_the_ui_thread() {
        use std::sync::Barrier;
        let mut text = String::new();
        while text.len() < (1 << 20) {
            text.push_str(&rust_lines(100));
        }
        let b = Buffer::new(&text);
        let mut h = Highlighter::new(Language::Rust, None).unwrap();
        let gate = Arc::new((Barrier::new(2), Barrier::new(2)));
        *h.shared.gate.lock().unwrap() = Some(Arc::clone(&gate));
        h.update(b.snapshot(), b.revision(), None, 0..60);
        // the worker has the request and has not started to parse
        gate.0.wait();
        assert!(h.take().is_none(), "nothing is published before the parse");
        assert!(h.pending_window().is_none());
        assert_eq!(h.passes(), 0);
        gate.1.wait();
        let spans = wait_for(&h, b.revision());
        assert!(spans.store.has(0));
        assert_eq!(h.passes(), 1);
        println!(
            "1 MiB rust: parse {:?}, lag {:?}",
            h.stats().parse,
            h.stats().lag
        );
    }

    #[test]
    fn text_over_the_cap_is_plain() {
        let big = "a".repeat(MAX_PARSE_BYTES + 1);
        assert!(highlight_language(Language::Rust, &big).is_empty());
    }
}

#[cfg(test)]
mod predicate_text_tests {
    use super::*;

    #[test]
    fn contiguous_predicate_text_borrows_and_remains_valid_across_nodes() {
        let text = "const é = é; const b = 3;";
        let snapshot = Snapshot::from_text(text);
        let mut parser = new_parser(Language::TypeScript, false).unwrap();
        let tree = parser.parse(text, None).unwrap();
        let root = tree.root_node();
        let declaration = root.named_child(0).unwrap().named_child(0).unwrap();
        let name = declaration.child_by_field_name("name").unwrap();
        let value = declaration.child_by_field_name("value").unwrap();
        let second = root.named_child(1).unwrap().named_child(0).unwrap();
        let other = second.child_by_field_name("name").unwrap();
        let mut provider = Text(&snapshot);
        let mut first = provider.text(name);
        let name_bytes = first.next().unwrap();
        assert!(matches!(name_bytes, Cow::Borrowed(_)));
        assert!(first.next().is_none());
        let equal_bytes = provider.text(value).next().unwrap();
        let unequal_bytes = provider.text(other).next().unwrap();
        assert_eq!(name_bytes.as_ref(), "é".as_bytes());
        assert_eq!(name_bytes, equal_bytes);
        assert_ne!(name_bytes, unequal_bytes);
        assert_eq!(unequal_bytes.as_ref(), b"b");
    }

    #[test]
    fn cross_chunk_unicode_predicate_text_preserves_full_node() {
        let identifier = "Alphaé".repeat(1000);
        let text = format!("const {identifier} = 1;");
        let snapshot = Snapshot::from_text(&text);
        let mut parser = new_parser(Language::TypeScript, false).unwrap();
        let tree = parser.parse(&text, None).unwrap();
        let name = tree
            .root_node()
            .named_child(0)
            .unwrap()
            .named_child(0)
            .unwrap()
            .child_by_field_name("name")
            .unwrap();
        assert!(matches!(snapshot.slice(name.byte_range()), Cow::Owned(_)));
        let mut provider = Text(&snapshot);
        let keyword = tree.root_node().named_child(0).unwrap().child(0).unwrap();
        let keyword_bytes = provider.text(keyword).next().unwrap();
        assert!(matches!(keyword_bytes, Cow::Borrowed(_)));
        assert_eq!(keyword_bytes.as_ref(), b"const");
        let mut chunks = provider.text(name);
        let bytes = chunks.next().unwrap();
        assert!(matches!(bytes, Cow::Owned(_)));
        assert!(chunks.next().is_none());
        assert_eq!(bytes.as_ref(), identifier.as_bytes());
        let again = provider.text(name).next().unwrap();
        assert_eq!(bytes, again);
    }

    #[test]
    fn query_predicates_compare_full_cross_chunk_unicode_nodes() {
        let identifier = "Alphaé".repeat(1000);
        let text =
            format!("const {identifier} = {identifier}; const {identifier}x = {identifier};");
        let snapshot = Snapshot::from_text(&text);
        let mut parser = new_parser(Language::TypeScript, false).unwrap();
        let tree = parser.parse(&text, None).unwrap();
        let first = tree
            .root_node()
            .named_child(0)
            .unwrap()
            .named_child(0)
            .unwrap();
        let name = first.child_by_field_name("name").unwrap();
        let value = first.child_by_field_name("value").unwrap();
        assert!(matches!(snapshot.slice(name.byte_range()), Cow::Owned(_)));
        assert!(matches!(snapshot.slice(value.byte_range()), Cow::Owned(_)));
        let grammar = Language::TypeScript.grammar();
        // This range intersects the first name, but excludes most of its bytes.
        // Query predicates must still see the complete node text, including
        // the equal value beyond the visible range.
        let middle = name.start_byte() + identifier.len() / 2;
        for predicate in ["(#eq? @name @value)", r#"(#match? @name "^Alphaé.*é$")"#] {
            let query = Query::new(
                &grammar,
                &format!("((variable_declarator name: (identifier) @name value: (identifier) @value) {predicate})"),
            ).unwrap();
            for range in [0..text.len(), middle..middle + 1] {
                let mut cursor = QueryCursor::new();
                cursor.set_byte_range(range);
                let mut matches = cursor.matches(&query, tree.root_node(), Text(&snapshot));
                let found = matches.next().unwrap();
                assert_eq!(found.captures.len(), 2);
                assert_eq!(found.captures[0].node.byte_range(), name.byte_range());
                assert_eq!(found.captures[1].node.byte_range(), value.byte_range());
                assert!(
                    matches.next().is_none(),
                    "unequal second identifier must not match"
                );
            }
        }
    }
}
