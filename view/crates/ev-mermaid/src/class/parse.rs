//! Class diagram syntax: classes with members, generics, labels and
//! annotations, relationships with their end markers, cardinalities and
//! labels, notes, lollipop interfaces, and namespaces that nest.
//!
//! The grammar follows Pele's `src/diagrams/class/parser.ts`, and what
//! the statements mean its `db.ts` and `members.ts` (MIT, see NOTICE).
//! Styling (`style`, `classDef`, `cssClass`, `:::`), links, callbacks,
//! and accessibility titles are accepted and change nothing.

use std::collections::HashMap;

use super::lex::{T, Token, tokenize};
use crate::Error;
use crate::source::{Line, MAX_EDGES, MAX_NESTING, MAX_NODES};

/// What an end of a relationship draws. The order is Mermaid's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Aggregation,
    Extension,
    Composition,
    Dependency,
    Lollipop,
}

/// A member line of a class as it is shown, and its classifier: `$` for
/// static (underlined), `*` for abstract (italic).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub text: String,
    pub classifier: Option<char>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub id: String,
    /// The generic type, as written between tildes.
    pub generic: String,
    pub label: String,
    pub attributes: Vec<Member>,
    pub methods: Vec<Member>,
    pub annotations: Vec<String>,
    /// The namespace the class was declared in.
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub id1: String,
    pub id2: String,
    /// The text at each end: Mermaid's cardinalities.
    pub title1: String,
    pub title2: String,
    pub label: Option<String>,
    pub end1: Option<End>,
    pub end2: Option<End>,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    pub class: Option<String>,
    pub text: String,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Namespace {
    pub id: String,
    pub label: String,
    pub parent: Option<String>,
    /// False for the ancestors made on the way to a dotted name such as
    /// `A.B.C`.
    pub explicit: bool,
}

/// A lollipop interface: its label and the class it hangs off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub id: String,
    pub label: String,
    pub class: String,
}

/// The settings Mermaid reads from a diagram's configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Draw `A.B` as namespace `B` inside `A`; otherwise as one
    /// namespace named `A.B`.
    pub hierarchical: bool,
    /// Leave out the member boxes of a class that has no members.
    pub hide_empty: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hierarchical: true,
            hide_empty: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diagram {
    pub direction: String,
    pub classes: Vec<Class>,
    pub relations: Vec<Relation>,
    pub notes: Vec<Note>,
    pub namespaces: Vec<Namespace>,
    pub interfaces: Vec<Interface>,
    pub config: Config,
    class_at: HashMap<String, usize>,
    namespace_at: HashMap<String, usize>,
    namespace_stack: Vec<String>,
}

/// Splits `Name~T~` into the name and its generic type.
fn split_name(id: &str) -> (&str, &str) {
    match id.find('~') {
        Some(at) if at > 0 => {
            let rest = &id[at + 1..];
            let end = rest.find('~').unwrap_or(rest.len());
            (&id[..at], &rest[..end])
        }
        _ => (id, ""),
    }
}

/// Mermaid's `parseGenericTypes`: `List~int~` becomes `List<int>`,
/// pairing tildes from the outside in, with its quirks around commas.
pub(crate) fn generics(input: &str) -> String {
    if !input.contains('~') {
        return input.to_string();
    }
    let tildes = |s: &str| s.matches('~').count();
    let pair = |s: &str| -> String {
        let count = tildes(s);
        if count <= 1 {
            return s.to_string();
        }
        let lead = count % 2 != 0 && s.starts_with('~');
        let mut chars: Vec<char> = s.chars().collect();
        let at: Vec<usize> = chars
            .iter()
            .enumerate()
            .skip(usize::from(lead))
            .filter(|(_, c)| **c == '~')
            .map(|(i, _)| i)
            .collect();
        let (mut lo, mut hi) = (0, at.len().saturating_sub(1));
        while lo < hi {
            chars[at[lo]] = '<';
            chars[at[hi]] = '>';
            lo += 1;
            hi -= 1;
        }
        chars.into_iter().collect()
    };
    let sets: Vec<&str> = input
        .split_inclusive(',')
        .flat_map(|s| match s.strip_suffix(',') {
            Some(head) => vec![head, ","],
            None => vec![s],
        })
        .collect();
    let mut output: Vec<String> = Vec::new();
    let mut i = 0;
    while i < sets.len() {
        let mut set = sets[i].to_string();
        if set == ","
            && i > 0
            && i + 1 < sets.len()
            && tildes(sets[i - 1]) == 1
            && tildes(sets[i + 1]) == 1
        {
            set = format!("{},{}", sets[i - 1], sets[i + 1]);
            i += 1;
            output.pop();
        }
        output.push(pair(&set));
        i += 1;
    }
    output.join("")
}

fn visibility(c: Option<char>) -> bool {
    matches!(c, Some('#' | '+' | '~' | '-'))
}

/// A member line, read as Pele's `ClassMember` reads it, turned into the
/// text that is shown, and whether it is a method: a method with no
/// parentheses to read is kept as an attribute.
fn member(input: &str, method: bool) -> (Member, bool) {
    let chars: Vec<char> = input.chars().collect();
    let slice = |a: usize, b: usize| -> String { chars[a.min(b)..b].iter().collect() };
    if method {
        // the first line with an opening parenthesis after its first
        // character and a closing one later.
        let n = chars.len();
        let line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
        let mut start = 0;
        while start < n {
            let mut end = start;
            while end < n && !line_end(chars[end]) {
                end += 1;
            }
            let mut close = end.saturating_sub(1);
            while close > start && chars[close] != ')' {
                close -= 1;
            }
            let mut open = close.saturating_sub(1);
            while open > start && chars[open] != '(' {
                open -= 1;
            }
            if close > start && open > start {
                let first = chars[start];
                let visible = visibility(Some(first)) && open > start + 1;
                let vis = if visible {
                    first.to_string()
                } else {
                    String::new()
                };
                let id = slice(if visible { start + 1 } else { start }, open);
                let parameters = slice(open + 1, close);
                let mut rest = close + 1;
                let mut classifier = None;
                if rest < n {
                    let next = chars[rest];
                    if next == '$' || next == '*' || next.is_whitespace() {
                        classifier = (!next.is_whitespace()).then_some(next);
                        rest += 1;
                    }
                }
                let mut stop = rest;
                while stop < n && !line_end(chars[stop]) {
                    stop += 1;
                }
                let mut returns = slice(rest, stop).trim().to_string();
                if classifier.is_none()
                    && let Some(last) = returns.chars().last()
                    && (last == '$' || last == '*')
                {
                    classifier = Some(last);
                    returns.pop();
                }
                let id = trim_id(&id);
                let mut text = format!("{vis}{}({})", generics(&id), generics(parameters.trim()));
                if !returns.is_empty() {
                    text.push_str(" : ");
                    text.push_str(&generics(&returns));
                }
                let text = crate::label::decode_entities(text.trim())
                    .trim()
                    .to_string();
                return (Member { text, classifier }, true);
            }
            start = end + 1;
        }
    }
    let first = chars.first().copied();
    let last = chars.last().copied();
    let vis = visibility(first);
    let classifier = last.filter(|c| *c == '$' || *c == '*');
    let from = usize::from(vis);
    let to = chars.len() - usize::from(classifier.is_some());
    let id = trim_id(&slice(from, to.max(from)));
    let shown = format!(
        "{}{}",
        if vis {
            first.map(String::from).unwrap_or_default()
        } else {
            String::new()
        },
        generics(&id)
    );
    let text = crate::label::decode_entities(shown.trim())
        .trim()
        .to_string();
    (Member { text, classifier }, false)
}

/// Pele keeps one leading space of a member's name and trims the rest.
fn trim_id(id: &str) -> String {
    if id.starts_with(' ') {
        format!(" {}", id.trim())
    } else {
        id.trim().to_string()
    }
}

impl Diagram {
    fn add_class(&mut self, id: &str) -> Result<usize, String> {
        let (name, generic) = split_name(id);
        if let Some(&at) = self.class_at.get(name) {
            return Ok(at);
        }
        if self.classes.len() + self.notes.len() >= MAX_NODES {
            return Err(format!("more than {MAX_NODES} classes"));
        }
        self.class_at.insert(name.to_string(), self.classes.len());
        self.classes.push(Class {
            id: name.to_string(),
            generic: generic.to_string(),
            label: name.to_string(),
            attributes: Vec::new(),
            methods: Vec::new(),
            annotations: Vec::new(),
            parent: None,
        });
        Ok(self.classes.len() - 1)
    }

    fn add_member(&mut self, class: &str, text: &str) -> Result<(), String> {
        let at = self.add_class(class)?;
        let text = text.trim();
        let c = &mut self.classes[at];
        if text.starts_with("<<") && text.ends_with(">>") && text.len() >= 4 {
            c.annotations.push(text[2..text.len() - 2].to_string());
        } else if text.find(')').is_some_and(|i| i > 0) {
            let (m, method) = member(text, true);
            if method {
                c.methods.push(m);
            } else {
                c.attributes.push(m);
            }
        } else if !text.is_empty() {
            c.attributes.push(member(text, false).0);
        }
        Ok(())
    }

    fn add_note(&mut self, text: String, class: Option<String>) -> Result<String, String> {
        if self.classes.len() + self.notes.len() >= MAX_NODES {
            return Err(format!("more than {MAX_NODES} classes and notes"));
        }
        let id = format!("note{}", self.notes.len());
        self.notes.push(Note {
            id: id.clone(),
            class,
            text,
            parent: None,
        });
        Ok(id)
    }

    fn add_relation(&mut self, mut r: Relation) -> Result<(), String> {
        if self.relations.len() >= MAX_EDGES {
            return Err(format!("more than {MAX_EDGES} relationships"));
        }
        match (r.end1, r.end2) {
            (Some(End::Lollipop), None) => {
                self.add_class(&r.id2)?;
                r.id1 = self.add_interface(&r.id1, &r.id2);
            }
            (None, Some(End::Lollipop)) => {
                self.add_class(&r.id1)?;
                r.id2 = self.add_interface(&r.id2, &r.id1);
            }
            _ => {
                self.add_class(&r.id1)?;
                self.add_class(&r.id2)?;
            }
        }
        r.id1 = split_name(&r.id1).0.to_string();
        r.id2 = split_name(&r.id2).0.to_string();
        r.title1 = r.title1.trim().to_string();
        r.title2 = r.title2.trim().to_string();
        self.relations.push(r);
        Ok(())
    }

    fn add_interface(&mut self, label: &str, class: &str) -> String {
        let id = format!("interface{}", self.interfaces.len());
        self.interfaces.push(Interface {
            id: id.clone(),
            label: label.to_string(),
            class: split_name(class).0.to_string(),
        });
        id
    }

    fn add_namespace(&mut self, id: &str, label: Option<&str>) -> Result<String, String> {
        if self.namespace_stack.len() >= MAX_NESTING {
            return Err(format!("namespaces nest deeper than {MAX_NESTING}"));
        }
        let prefix = self.namespace_stack.last().cloned();
        let qualified = match &prefix {
            Some(p) => format!("{p}.{id}"),
            None => id.to_string(),
        };
        self.namespace_stack.push(qualified.clone());
        if let Some(&at) = self.namespace_at.get(&qualified) {
            let ns = &mut self.namespaces[at];
            ns.explicit = true;
            if let Some(l) = label.filter(|l| !l.is_empty()) {
                ns.label = l.to_string();
            }
            return Ok(qualified);
        }
        let mut parent = prefix.clone();
        let mut from = prefix.as_ref().map_or(0, |p| p.len() + 1);
        loop {
            let dot = qualified[from..].find('.').map(|i| from + i);
            let leaf = dot.is_none();
            let current = &qualified[..dot.unwrap_or(qualified.len())];
            if let Some(&at) = self.namespace_at.get(current) {
                if leaf {
                    self.namespaces[at].explicit = true;
                }
                if self.namespaces[at].parent.is_none() && parent.is_some() {
                    self.namespaces[at].parent.clone_from(&parent);
                }
            } else {
                if self.namespaces.len() >= MAX_NODES {
                    return Err(format!("more than {MAX_NODES} namespaces"));
                }
                let part = &qualified[from..dot.unwrap_or(qualified.len())];
                self.namespace_at
                    .insert(current.to_string(), self.namespaces.len());
                self.namespaces.push(Namespace {
                    id: current.to_string(),
                    label: match label {
                        Some(l) if leaf && !l.is_empty() => l.to_string(),
                        _ => part.to_string(),
                    },
                    parent: parent.clone(),
                    explicit: leaf,
                });
            }
            let Some(dot) = dot else {
                return Ok(qualified);
            };
            parent = Some(current.to_string());
            from = dot + 1;
        }
    }

    fn close_namespace(&mut self, id: &str, classes: &[String], notes: &[String]) {
        self.namespace_stack.pop();
        if !self.namespace_at.contains_key(id) {
            return;
        }
        for name in classes {
            if let Some(&at) = self.class_at.get(split_name(name).0) {
                self.classes[at].parent = Some(id.to_string());
            }
        }
        for name in notes {
            if let Some(note) = self.notes.iter_mut().find(|n| n.id == *name) {
                note.parent = Some(id.to_string());
            }
        }
    }

    /// The class named `id`, if there is one.
    pub fn class(&self, id: &str) -> Option<usize> {
        self.class_at.get(id).copied()
    }
}

/// Mermaid's relation end numbers.
fn end_of(t: T) -> Option<End> {
    match t {
        T::Aggregation => Some(End::Aggregation),
        T::Extension => Some(End::Extension),
        T::Composition => Some(End::Composition),
        T::Dependency => Some(End::Dependency),
        T::Lollipop => Some(End::Lollipop),
        _ => None,
    }
}

fn alphanum(t: T) -> bool {
    matches!(t, T::UnicodeText | T::Alpha | T::Minus)
}

fn style_part(t: T) -> bool {
    matches!(
        t,
        T::Alpha | T::Colon | T::Brkt | T::Style | T::Pct | T::Label
    )
}

struct Parser<'a> {
    tokens: &'a [Token],
    i: usize,
    d: Diagram,
    /// Where each source line starts in the joined text, in chars, and
    /// its number.
    lines: Vec<(usize, usize)>,
}

type Res<T> = Result<T, Error>;

impl Parser<'_> {
    fn t(&self) -> T {
        self.tokens[self.i.min(self.tokens.len() - 1)].t
    }

    fn peek(&self, k: usize) -> T {
        self.tokens[(self.i + k).min(self.tokens.len() - 1)].t
    }

    fn text(&self) -> String {
        self.tokens[self.i.min(self.tokens.len() - 1)].text.clone()
    }

    fn line(&self) -> usize {
        let start = self.tokens[self.i.min(self.tokens.len() - 1)].start;
        let k = self.lines.partition_point(|&(s, _)| s <= start);
        self.lines[k.saturating_sub(1)].1
    }

    fn fail<X>(&self, expected: &str) -> Res<X> {
        if self.t() == T::Error {
            return Err(Error::syntax(self.line(), "unexpected character"));
        }
        Err(Error::syntax(
            self.line(),
            &format!("expected {expected}, got {:?}", self.t()),
        ))
    }

    fn limit<X>(r: Result<X, String>) -> Res<X> {
        r.map_err(Error::limit)
    }

    fn expect(&mut self, t: T) -> Res<String> {
        if self.t() != t {
            return self.fail(&format!("{t:?}"));
        }
        let s = self.text();
        self.i += 1;
        Ok(s)
    }

    fn alpha_num(&mut self) -> Res<String> {
        if !alphanum(self.t()) {
            return self.fail("a name");
        }
        let s = self.text();
        self.i += 1;
        Ok(s)
    }

    fn name(&mut self, generic: bool) -> Res<String> {
        let mut out = String::new();
        loop {
            if self.t() == T::BquoteStr {
                out.push_str(&self.text());
                self.i += 1;
                break;
            }
            if !alphanum(self.t()) {
                return self.fail("a name");
            }
            out.push_str(&self.text());
            self.i += 1;
            let t = self.t();
            if t == T::Dot {
                out.push('.');
                self.i += 1;
            } else if !alphanum(t) && t != T::BquoteStr {
                break;
            }
        }
        if generic && self.t() == T::GenericType {
            out.push('~');
            out.push_str(&self.text());
            out.push('~');
            self.i += 1;
        }
        Ok(out)
    }

    fn class_label(&mut self) -> Res<String> {
        self.i += 1;
        let label = self.expect(T::Str)?;
        self.expect(T::Sqe)?;
        Ok(label)
    }

    fn members(&mut self) -> Res<Vec<String>> {
        if self.t() != T::Member {
            return self.fail("a member or '}'");
        }
        let mut list = Vec::new();
        while self.t() == T::Member {
            list.push(self.text());
            self.i += 1;
        }
        self.expect(T::StructStop)?;
        Ok(list)
    }

    fn add_members(&mut self, id: &str, members: &[String]) -> Res<()> {
        for m in members {
            let r = self.d.add_member(id, m);
            Self::limit(r)?;
        }
        Ok(())
    }

    fn body(&mut self, id: &str) -> Res<()> {
        self.i += 1;
        if self.t() == T::StructStop {
            self.i += 1;
            Ok(())
        } else {
            let m = self.members()?;
            self.add_members(id, &m)
        }
    }

    fn class_statement(&mut self) -> Res<String> {
        self.i += 1;
        let id = self.name(true)?;
        let at = self.d.add_class(&id);
        let at = Self::limit(at)?;
        if self.t() == T::Sqs {
            let label = self.class_label()?;
            self.d.classes[at].label = label;
        }
        match self.t() {
            T::StyleSeparator => {
                self.i += 1;
                self.alpha_num()?;
                if self.t() == T::StructStart {
                    self.i += 1;
                    let m = self.members()?;
                    self.add_members(&id, &m)?;
                }
            }
            T::StructStart => self.body(&id)?,
            T::AnnotationStart => {
                self.i += 1;
                let annotation = self.alpha_num()?;
                self.expect(T::AnnotationEnd)?;
                self.d.classes[at].annotations.push(annotation);
                if self.t() == T::StructStart {
                    self.body(&id)?;
                }
            }
            _ => {}
        }
        Ok(id)
    }

    fn note_statement(&mut self) -> Res<String> {
        let t = self.t();
        self.i += 1;
        let r = if t == T::Note {
            let text = self.expect(T::Str)?;
            self.d.add_note(text, None)
        } else {
            let id = self.name(true)?;
            let text = self.expect(T::Str)?;
            self.d.add_note(text, Some(id))
        };
        Self::limit(r)
    }

    fn namespace_statement(&mut self) -> Res<()> {
        // (namespace, its classes, its notes), innermost last.
        let mut open: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
        loop {
            self.i += 1;
            let ns = self.name(false)?;
            let label = if self.t() == T::Sqs {
                Some(self.class_label()?)
            } else {
                None
            };
            let r = self.d.add_namespace(&ns, label.as_deref());
            let id = Self::limit(r)?;
            self.expect(T::StructStart)?;
            if self.t() == T::Newline {
                self.i += 1;
            }
            open.push((id, Vec::new(), Vec::new()));
            let mut item = true;
            while item {
                let t = self.t();
                if t == T::Namespace {
                    break;
                }
                if t == T::Class {
                    let c = self.class_statement()?;
                    open.last_mut().expect("an open namespace").1.push(c);
                } else if t == T::Note || t == T::NoteFor {
                    let n = self.note_statement()?;
                    open.last_mut().expect("an open namespace").2.push(n);
                } else {
                    return self.fail("a class, note, or namespace");
                }
                loop {
                    if self.t() == T::Newline {
                        let next = self.peek(1);
                        if matches!(next, T::Namespace | T::Class | T::Note | T::NoteFor) {
                            self.i += 1;
                            break;
                        }
                        self.i += 1;
                    }
                    self.expect(T::StructStop)?;
                    let (id, classes, notes) = open.pop().expect("an open namespace");
                    self.d.close_namespace(&id, &classes, &notes);
                    if open.is_empty() {
                        item = false;
                        break;
                    }
                }
            }
            if open.is_empty() {
                return Ok(());
            }
        }
    }

    fn relation_end(&mut self) -> Option<End> {
        let end = end_of(self.t());
        if end.is_some() {
            self.i += 1;
        }
        end
    }

    fn class_or_relation(&mut self) -> Res<()> {
        let id1 = self.name(true)?;
        let t = self.t();
        if t == T::Label {
            let label = cleanup_label(&self.text());
            self.i += 1;
            let r = self.d.add_member(&id1, &label);
            return Self::limit(r);
        }
        let mut title1 = String::new();
        if t == T::Str {
            title1 = self.text();
            self.i += 1;
        } else if end_of(t).is_none() && t != T::Line && t != T::DottedLine {
            return Ok(());
        }
        let end1 = self.relation_end();
        let t = self.t();
        if t != T::Line && t != T::DottedLine {
            return self.fail("a relationship line");
        }
        self.i += 1;
        let end2 = self.relation_end();
        let title2 = if self.t() == T::Str {
            let s = self.text();
            self.i += 1;
            s
        } else {
            String::new()
        };
        let id2 = self.name(true)?;
        let label = if self.t() == T::Label {
            let l = cleanup_label(&self.text());
            self.i += 1;
            Some(l)
        } else {
            None
        };
        let r = self.d.add_relation(Relation {
            id1,
            id2,
            title1,
            title2,
            label,
            end1,
            end2,
            dashed: t == T::DottedLine,
        });
        Self::limit(r)
    }

    fn styles(&mut self) -> Res<()> {
        loop {
            if !style_part(self.t()) {
                return self.fail("a style");
            }
            while style_part(self.t()) {
                self.i += 1;
            }
            if self.t() != T::Comma {
                return Ok(());
            }
            self.i += 1;
        }
    }

    fn tooltip(&mut self) {
        if self.t() == T::Str {
            self.i += 1;
        }
    }

    fn link_statement(&mut self) -> Res<()> {
        self.expect(T::Str)?;
        if self.t() == T::Str {
            self.i += 1;
        }
        if self.t() == T::LinkTarget {
            self.i += 1;
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)] // one switch, as in the parser it ports
    fn statement(&mut self) -> Res<()> {
        let t = self.t();
        match t {
            T::UnicodeText | T::Alpha | T::Minus | T::BquoteStr => self.class_or_relation(),
            T::Namespace => self.namespace_statement(),
            T::Class => self.class_statement().map(|_| ()),
            T::AnnotationStart => {
                self.i += 1;
                let annotation = self.alpha_num()?;
                self.expect(T::AnnotationEnd)?;
                let id = self.name(true)?;
                let at = self.d.add_class(&id);
                let at = Self::limit(at)?;
                self.d.classes[at].annotations.push(annotation);
                Ok(())
            }
            T::Callback => {
                self.i += 1;
                self.name(true)?;
                self.expect(T::Str)?;
                self.tooltip();
                Ok(())
            }
            T::Link => {
                self.i += 1;
                self.name(true)?;
                self.link_statement()
            }
            T::Click => {
                self.i += 1;
                self.name(true)?;
                if self.t() == T::Href {
                    self.i += 1;
                    return self.link_statement();
                }
                self.expect(T::CallbackName)?;
                if self.t() == T::CallbackArgs {
                    self.i += 1;
                }
                self.tooltip();
                Ok(())
            }
            T::Style => {
                self.i += 1;
                self.expect(T::Alpha)?;
                self.styles()
            }
            T::CssClass => {
                self.i += 1;
                self.expect(T::Str)?;
                self.expect(T::Alpha)?;
                Ok(())
            }
            T::Note | T::NoteFor => self.note_statement().map(|_| ()),
            T::ClassDef => {
                self.i += 1;
                self.expect(T::Alpha)?;
                while self.t() == T::Comma {
                    self.i += 1;
                    self.expect(T::Alpha)?;
                }
                self.styles()
            }
            T::DirectionTb | T::DirectionBt | T::DirectionRl | T::DirectionLr => {
                self.i += 1;
                self.d.direction = match t {
                    T::DirectionTb => "TB",
                    T::DirectionBt => "BT",
                    T::DirectionRl => "RL",
                    _ => "LR",
                }
                .to_string();
                Ok(())
            }
            T::AccTitle => {
                self.i += 1;
                self.expect(T::AccTitleValue).map(|_| ())
            }
            T::AccDescr => {
                self.i += 1;
                self.expect(T::AccDescrValue).map(|_| ())
            }
            // a member line outside a class body is skipped.
            T::Member | T::AccDescrMultilineValue => {
                self.i += 1;
                Ok(())
            }
            _ => self.fail("a statement"),
        }
    }
}

fn cleanup_label(label: &str) -> String {
    label.strip_prefix(':').unwrap_or(label).trim().to_string()
}

pub fn parse(lines: &[Line], config: Config) -> Result<Diagram, Error> {
    let mut joined = String::new();
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for l in lines {
        starts.push((at, l.num));
        joined.push_str(&l.text);
        joined.push('\n');
        at += l.text.chars().count() + 1;
    }
    let chars: Vec<char> = joined.chars().collect();
    let tokens = tokenize(&chars);
    let mut p = Parser {
        tokens: &tokens,
        i: 0,
        d: Diagram {
            direction: "TB".to_string(),
            config,
            ..Diagram::default()
        },
        lines: starts,
    };
    if p.t() != T::ClassDiagram {
        return Err(Error::syntax(
            lines[0].num,
            "expected a classDiagram header",
        ));
    }
    p.i += 1;
    p.expect(T::Newline)?;
    loop {
        if matches!(p.t(), T::Eof | T::End) {
            break;
        }
        p.statement()?;
        if p.t() != T::Newline {
            break;
        }
        p.i += 1;
    }
    p.expect(T::Eof)?;
    Ok(p.d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;

    fn parsed(src: &str) -> Diagram {
        parse(&prepare(src).expect("prepares"), Config::default()).expect("parses")
    }

    #[test]
    fn reads_classes_members_and_relations() {
        let d = parsed(
            "classDiagram\n  Animal <|-- Duck\n  Animal : +int age\n  Animal: +isMammal()\n  class Duck{\n    +String beakColor\n    +swim()$\n    +quack() bool\n  }\n  Duck \"1\" *-- \"many\" Egg : lays\n",
        );
        let names: Vec<_> = d.classes.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(names, ["Animal", "Duck", "Egg"]);
        let duck = &d.classes[1];
        assert_eq!(duck.attributes[0].text, "+String beakColor");
        assert_eq!(duck.methods[0].text, "+swim()");
        assert_eq!(duck.methods[0].classifier, Some('$'));
        assert_eq!(duck.methods[1].text, "+quack() : bool");
        let r = &d.relations[1];
        assert_eq!((r.end1, r.end2), (Some(End::Composition), None));
        assert_eq!((r.title1.as_str(), r.title2.as_str()), ("1", "many"));
        assert_eq!(r.label.as_deref(), Some("lays"));
        assert_eq!(d.relations[0].end1, Some(End::Extension));
    }

    #[test]
    fn reads_generics_annotations_and_namespaces() {
        let d = parsed(
            "classDiagram\n  namespace Shop.Orders {\n    class Square~Shape~ {\n      <<interface>>\n      +List~int~ ids\n    }\n  }\n  Square ..|> Base\n  note for Base \"a note\"\n  Square --() Shape\n",
        );
        let sq = &d.classes[0];
        assert_eq!((sq.id.as_str(), sq.generic.as_str()), ("Square", "Shape"));
        assert_eq!(sq.annotations, ["interface"]);
        assert_eq!(sq.attributes[0].text, "+List<int> ids");
        assert_eq!(sq.parent.as_deref(), Some("Shop.Orders"));
        let ns: Vec<_> = d
            .namespaces
            .iter()
            .map(|n| (n.id.as_str(), n.label.as_str(), n.explicit))
            .collect();
        assert_eq!(
            ns,
            [("Shop", "Shop", false), ("Shop.Orders", "Orders", true)]
        );
        assert!(d.relations[0].dashed);
        assert_eq!(d.notes[0].class.as_deref(), Some("Base"));
        assert_eq!(d.interfaces[0].label, "Shape");
        assert_eq!(d.relations[1].id2, "interface0");
    }

    #[test]
    fn says_where_syntax_is_wrong() {
        let err = parse(
            &prepare("classDiagram\n  A <|-- B\n  A <|-\n").expect("prepares"),
            Config::default(),
        )
        .expect_err("fails");
        assert!(matches!(err, Error::Syntax { line: 3, .. }), "{err}");
    }
}
