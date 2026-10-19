//! The class diagram tokenizer, ported from Pele's
//! `src/diagrams/class/lexer.ts` (MIT, see NOTICE): Mermaid's lexer
//! states, so that member bodies, generics, strings, and namespaces split
//! the way Mermaid splits them.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum T {
    End,
    Error,
    ClassDiagram,
    Newline,
    Eof,
    Sqs,
    Str,
    Sqe,
    Dot,
    GenericType,
    Label,
    AccTitle,
    AccTitleValue,
    AccDescr,
    AccDescrValue,
    AccDescrMultilineValue,
    StructStart,
    StructStop,
    Namespace,
    StyleSeparator,
    AnnotationStart,
    AnnotationEnd,
    Class,
    Member,
    NoteFor,
    Note,
    ClassDef,
    Alpha,
    Comma,
    DirectionTb,
    DirectionBt,
    DirectionRl,
    DirectionLr,
    Aggregation,
    Extension,
    Composition,
    Dependency,
    Lollipop,
    Line,
    DottedLine,
    Callback,
    Link,
    LinkTarget,
    Click,
    CallbackName,
    CallbackArgs,
    Href,
    Style,
    CssClass,
    Colon,
    Brkt,
    Pct,
    Minus,
    UnicodeText,
    BquoteStr,
    EdgeState,
    EofInStruct,
    OpenInStruct,
    Plus,
    Equals,
    Punctuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum S {
    Initial,
    String,
    Bqstring,
    Generic,
    CallbackName,
    CallbackArgs,
    AccTitle,
    AccDescr,
    AccDescrMultiline,
    Cls,
    ClassBody,
    Namespace,
    NamespaceBody,
}

impl S {
    /// The token each state gives at the end of input.
    fn at_end(self) -> T {
        match self {
            S::String => T::Str,
            S::Generic => T::GenericType,
            S::CallbackName => T::CallbackName,
            S::CallbackArgs => T::CallbackArgs,
            S::AccTitle => T::AccTitleValue,
            S::AccDescr => T::AccDescrValue,
            S::AccDescrMultiline => T::AccDescrMultilineValue,
            S::ClassBody | S::NamespaceBody => T::EofInStruct,
            S::Initial | S::Bqstring | S::Cls | S::Namespace => T::Eof,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub t: T,
    pub text: String,
    /// Where the token starts, in chars.
    pub start: usize,
}

/// A character of `\w`.
fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_space(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_whitespace() || c == '\u{feff}')
}

struct Lexer<'a> {
    src: &'a [char],
    out: Vec<Token>,
    stack: Vec<S>,
    state: S,
    p: usize,
}

impl Lexer<'_> {
    fn at(&self, i: usize) -> Option<char> {
        self.src.get(i).copied()
    }

    fn emit(&mut self, t: T, s: usize, e: usize) -> bool {
        self.out.push(Token {
            t,
            text: self.src[s..e].iter().collect(),
            start: s,
        });
        self.p = e;
        true
    }

    fn push(&mut self, s: S) {
        self.stack.push(self.state);
        self.state = s;
    }

    fn pop(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        }
    }

    fn starts_with(&self, at: usize, word: &str) -> bool {
        (at..).zip(word.chars()).all(|(i, c)| self.at(i) == Some(c))
    }

    fn kw(&self, word: &str) -> bool {
        self.starts_with(self.p, word) && !is_word(self.at(self.p + word.chars().count()))
    }

    fn skip_ws(&self, mut q: usize) -> usize {
        while is_space(self.at(q)) {
            q += 1;
        }
        q
    }

    fn until(&self, ch: char) -> usize {
        self.src[self.p..]
            .iter()
            .position(|&c| c == ch)
            .map_or(self.src.len(), |i| self.p + i)
    }

    /// A run of whitespace is a newline up to its last line feed; the
    /// rest is skipped.
    fn space(&mut self, leaves: bool) {
        let mut q = self.p;
        let mut k = None;
        while is_space(self.at(q)) {
            if self.at(q) == Some('\n') {
                k = Some(q);
            }
            q += 1;
        }
        let Some(k) = k else {
            self.p = q;
            return;
        };
        if leaves {
            self.pop();
        }
        self.emit(T::Newline, self.p, k + 1);
    }

    /// The keywords that every state recognizes.
    fn keyword(&mut self, c: char) -> bool {
        let p = self.p;
        match c {
            'c' => {
                if self.kw("cssClass") {
                    return self.emit(T::CssClass, p, p + 8);
                }
                if self.kw("callback") {
                    return self.emit(T::Callback, p, p + 8);
                }
                if self.kw("click") {
                    return self.emit(T::Click, p, p + 5);
                }
            }
            'l' if self.kw("link") => return self.emit(T::Link, p, p + 4),
            'n' => {
                if self.kw("note for") {
                    return self.emit(T::NoteFor, p, p + 8);
                }
                if self.kw("note") {
                    return self.emit(T::Note, p, p + 4);
                }
            }
            '<' if self.at(p + 1) == Some('<') => return self.emit(T::AnnotationStart, p, p + 2),
            '>' if self.at(p + 1) == Some('>') => return self.emit(T::AnnotationEnd, p, p + 2),
            'h' if self.kw("href") => return self.emit(T::Href, p, p + 4),
            _ => {}
        }
        false
    }

    #[allow(clippy::too_many_lines)] // one switch, as in the lexer it ports
    fn common(&mut self, c: char) -> bool {
        if self.keyword(c) {
            return true;
        }
        let p = self.p;
        let d = self.at(p + 1);
        match c {
            '"' => {
                self.push(S::String);
                self.p += 1;
                return true;
            }
            '~' => {
                self.push(S::Generic);
                self.p += 1;
                return true;
            }
            '`' => {
                self.push(S::Bqstring);
                self.p += 1;
                return true;
            }
            '_' => {
                for (word, n) in [("_self", 5), ("_blank", 6), ("_parent", 7), ("_top", 4)] {
                    if self.kw(word) {
                        return self.emit(T::LinkTarget, p, p + n);
                    }
                }
            }
            '<' => {
                return if d == Some('|') {
                    self.emit(T::Extension, p, p + 2)
                } else {
                    self.emit(T::Dependency, p, p + 1)
                };
            }
            '|' => return d == Some('>') && self.emit(T::Extension, p, p + 2),
            '>' => return self.emit(T::Dependency, p, p + 1),
            '*' => return self.emit(T::Composition, p, p + 1),
            'o' if !is_word(d) => return self.emit(T::Aggregation, p, p + 1),
            '(' => return d == Some(')') && self.emit(T::Lollipop, p, p + 2),
            '-' => {
                return if d == Some('-') {
                    self.emit(T::Line, p, p + 2)
                } else {
                    self.emit(T::Minus, p, p + 1)
                };
            }
            '.' => {
                return if d == Some('.') {
                    self.emit(T::DottedLine, p, p + 2)
                } else {
                    self.emit(T::Dot, p, p + 1)
                };
            }
            ':' => {
                let mut q = p + 1;
                while let Some(ch) = self.at(q) {
                    if ch == ':' || ch == '\n' || ch == ';' {
                        break;
                    }
                    q += 1;
                }
                if q > p + 1 {
                    return self.emit(T::Label, p, q);
                }
                return d == Some(':')
                    && self.at(p + 2) == Some(':')
                    && self.emit(T::StyleSeparator, p, p + 3);
            }
            '+' => return self.emit(T::Plus, p, p + 1),
            '%' => return self.emit(T::Pct, p, p + 1),
            '=' => return self.emit(T::Equals, p, p + 1),
            '[' => return self.emit(T::Sqs, p, p + 1),
            ']' => return self.emit(T::Sqe, p, p + 1),
            '!' | '#' | '$' | '&' | '\'' | ',' | '?' | '\\' | '/' => {
                return self.emit(T::Punctuation, p, p + 1);
            }
            _ => {}
        }
        if is_word(Some(c)) {
            let mut q = p + 1;
            while is_word(self.at(q)) {
                q += 1;
            }
            return self.emit(T::Alpha, p, q);
        }
        u32::from(c) >= 0xaa && c.is_alphabetic() && self.emit(T::UnicodeText, p, p + 1)
    }

    /// Mermaid's `.*direction\s+TB[^\n]*`, tried at every token: a line
    /// with a direction statement anywhere in what is left of it is one.
    fn direction(&mut self) -> bool {
        let end = self.src[self.p..]
            .iter()
            .position(|&c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .map_or(self.src.len(), |i| self.p + i);
        let line = &self.src[self.p..end];
        if line.len() < 11 {
            return false;
        }
        let found = |dir: &str| {
            let dir: Vec<char> = dir.chars().collect();
            (0..line.len()).any(|i| {
                let word = "direction"
                    .chars()
                    .enumerate()
                    .all(|(k, c)| line.get(i + k) == Some(&c));
                if !word {
                    return false;
                }
                let mut j = i + 9;
                let spaced = j < line.len() && line[j].is_whitespace();
                while j < line.len() && line[j].is_whitespace() {
                    j += 1;
                }
                spaced && line.get(j..j + 2) == Some(&dir[..])
            })
        };
        for (dir, t) in [
            ("TB", T::DirectionTb),
            ("BT", T::DirectionBt),
            ("RL", T::DirectionRl),
            ("LR", T::DirectionLr),
        ] {
            if found(dir) {
                // `[^\n]*` runs to the line feed, past a carriage return.
                let stop = self.src[self.p..]
                    .iter()
                    .position(|&c| c == '\n')
                    .map_or(self.src.len(), |i| self.p + i);
                return self.emit(t, self.p, stop);
            }
        }
        false
    }

    fn initial(&mut self, c: char) -> bool {
        if self.direction() {
            return true;
        }
        if is_space(Some(c)) {
            self.space(false);
            return true;
        }
        let p = self.p;
        match c {
            '%' if self.at(p + 1) == Some('%') => {
                let mut e = self.until('\n');
                while matches!(self.at(e), Some('\n' | '\r')) {
                    e += 1;
                }
                self.p = e;
                return true;
            }
            'a' => {
                let title = self.starts_with(p, "accTitle");
                if title || self.starts_with(p, "accDescr") {
                    let q = self.skip_ws(p + 8);
                    match self.at(q) {
                        Some(':') => {
                            let e = self.skip_ws(q + 1);
                            self.emit(if title { T::AccTitle } else { T::AccDescr }, p, e);
                            self.push(if title { S::AccTitle } else { S::AccDescr });
                            return true;
                        }
                        Some('{') if !title => {
                            self.p = self.skip_ws(q + 1);
                            self.push(S::AccDescrMultiline);
                            return true;
                        }
                        _ => {}
                    }
                }
            }
            'c' => {
                if self.kw("classDiagram-v2") {
                    return self.emit(T::ClassDiagram, p, p + 15);
                }
                if self.kw("classDiagram") {
                    return self.emit(T::ClassDiagram, p, p + 12);
                }
                if self.starts_with(p, "call") && is_space(self.at(p + 4)) {
                    self.p = self.skip_ws(p + 4);
                    self.push(S::CallbackName);
                    return true;
                }
                if self.kw("classDef") {
                    return self.emit(T::ClassDef, p, p + 8);
                }
                if self.kw("class") {
                    self.push(S::Cls);
                    return self.emit(T::Class, p, p + 5);
                }
            }
            '[' if self.starts_with(p + 1, "*]") => return self.emit(T::EdgeState, p, p + 3),
            's' if self.kw("style") => return self.emit(T::Style, p, p + 5),
            'n' if self.kw("namespace") => {
                self.push(S::Namespace);
                return self.emit(T::Namespace, p, p + 9);
            }
            ',' => return self.emit(T::Comma, p, p + 1),
            '#' => return self.emit(T::Brkt, p, p + 1),
            _ => {}
        }
        self.common(c) || (c == ':' && self.emit(T::Colon, p, p + 1))
    }

    #[allow(clippy::too_many_lines)] // one switch over the states
    fn step(&mut self, c: char) -> bool {
        let p = self.p;
        match self.state {
            S::Initial => return self.initial(c),
            S::Cls => {
                if is_space(Some(c)) {
                    self.space(true);
                } else if c == '}' {
                    self.pop();
                    self.pop();
                    self.emit(T::StructStop, p, p + 1);
                } else if c == '{' {
                    self.push(S::ClassBody);
                    self.emit(T::StructStart, p, p + 1);
                } else {
                    return self.common(c);
                }
            }
            S::ClassBody => {
                if c == '"' {
                    self.push(S::String);
                    self.p += 1;
                } else if c == '}' {
                    self.pop();
                    self.emit(T::StructStop, p, p + 1);
                } else if c == '[' && self.starts_with(p + 1, "*]") {
                    self.emit(T::EdgeState, p, p + 3);
                } else if c == '{' {
                    self.emit(T::OpenInStruct, p, p + 1);
                } else if c == '\n' {
                    self.p += 1;
                } else {
                    let mut q = p + 1;
                    while let Some(ch) = self.at(q) {
                        if ch == '{' || ch == '}' || ch == '\n' {
                            break;
                        }
                        q += 1;
                    }
                    self.emit(T::Member, p, q);
                }
            }
            S::Namespace => {
                if is_space(Some(c)) {
                    self.space(true);
                } else if c == '{' {
                    self.push(S::NamespaceBody);
                    self.emit(T::StructStart, p, p + 1);
                } else if c == '}' {
                    // the brace is read again in the state the namespace
                    // was opened from.
                    self.pop();
                } else if c == 'n' && self.kw("namespace") {
                    self.push(S::Namespace);
                    self.emit(T::Namespace, p, p + 9);
                } else {
                    return self.common(c);
                }
            }
            S::NamespaceBody => {
                if is_space(Some(c)) {
                    self.space(false);
                } else if c == '}' {
                    self.pop();
                    self.emit(T::StructStop, p, p + 1);
                } else if c == 'n' && self.kw("namespace") {
                    self.push(S::Namespace);
                    self.emit(T::Namespace, p, p + 9);
                } else if c == '[' && self.starts_with(p + 1, "*]") {
                    self.emit(T::EdgeState, p, p + 3);
                } else if c == 'c' && self.kw("class") {
                    self.push(S::Cls);
                    self.emit(T::Class, p, p + 5);
                } else {
                    return self.common(c);
                }
            }
            S::String => {
                if c == '"' {
                    self.pop();
                    self.p += 1;
                } else {
                    self.emit(T::Str, p, self.until('"'));
                }
            }
            S::Generic => {
                if c == '"' {
                    self.push(S::String);
                    self.p += 1;
                } else if self.keyword(c) {
                } else if c == '~' {
                    self.pop();
                    self.p += 1;
                } else {
                    self.emit(T::GenericType, p, self.until('~'));
                }
            }
            S::Bqstring => {
                if c == '"' {
                    self.push(S::String);
                    self.p += 1;
                } else if self.keyword(c) {
                } else if c == '~' {
                    self.push(S::Generic);
                    self.p += 1;
                } else if c == '`' {
                    self.pop();
                    self.p += 1;
                } else {
                    self.emit(T::BquoteStr, p, self.until('`'));
                }
            }
            S::CallbackName => {
                if c == '(' {
                    let q = self.skip_ws(p + 1);
                    self.pop();
                    if self.at(q) == Some(')') {
                        self.p = q + 1;
                    } else {
                        self.push(S::CallbackArgs);
                        self.p += 1;
                    }
                } else {
                    self.emit(T::CallbackName, p, self.until('('));
                }
            }
            S::CallbackArgs => {
                if c == ')' {
                    self.pop();
                    self.p += 1;
                } else {
                    self.emit(T::CallbackArgs, p, self.until(')'));
                }
            }
            S::AccTitle | S::AccDescr => {
                let t = if self.state == S::AccTitle {
                    T::AccTitleValue
                } else {
                    T::AccDescrValue
                };
                self.emit(t, p, self.until('\n'));
                self.pop();
            }
            S::AccDescrMultiline => {
                if c == '}' {
                    self.pop();
                    self.p += 1;
                } else {
                    self.emit(T::AccDescrMultilineValue, p, self.until('}'));
                }
            }
        }
        true
    }
}

/// Splits `src` into tokens. A character no state reads ends the list
/// with an error token.
pub(super) fn tokenize(src: &[char]) -> Vec<Token> {
    let mut lx = Lexer {
        src,
        out: Vec::new(),
        stack: Vec::new(),
        state: S::Initial,
        p: 0,
    };
    loop {
        let Some(c) = lx.at(lx.p) else {
            let t = lx.state.at_end();
            lx.out.push(Token {
                t,
                text: String::new(),
                start: src.len(),
            });
            break;
        };
        if !lx.step(c) {
            let start = lx.p;
            lx.out.push(Token {
                t: T::Error,
                text: String::new(),
                start,
            });
            return lx.out;
        }
    }
    lx.out.push(Token {
        t: T::End,
        text: String::new(),
        start: src.len(),
    });
    lx.out
}
