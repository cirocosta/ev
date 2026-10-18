//! State diagram syntax, read line by line into the statement tree that
//! Mermaid's grammar builds: states, transitions, composites, regions,
//! notes, and directions.
//!
//! The tree and its meaning follow Pele's `src/diagrams/state/parser.ts`
//! (MIT, see NOTICE); its tokenizer is not ported. Styling statements
//! (`classDef`, `class`, `style`, `:::class`), `click`, `scale`, `hide empty
//! description`, accessibility titles, and floating notes are accepted
//! and change nothing, as in Mermaid.

use crate::Error;
use crate::source::{Line, MAX_EDGES, MAX_NESTING, MAX_NODES};

/// What a state statement says its state is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Default,
    Fork,
    Join,
    Choice,
    /// A `--` line, which splits a composite into regions.
    Divider,
}

/// A state's description: none, a line, or a title and its lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Description {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub left: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub id: String,
    pub kind: Kind,
    pub description: Description,
    /// The statements inside a composite.
    pub doc: Option<Vec<Stmt>>,
    pub note: Option<Note>,
    /// For `[*]`: whether it starts (true) or ends (false) its document.
    pub start: Option<bool>,
}

impl State {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            kind: Kind::Default,
            description: Description::None,
            doc: None,
            note: None,
            start: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    State(State),
    Relation(State, State, String),
    Dir(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    pub doc: Vec<Stmt>,
    /// How many `--` dividers were read: regions made later number on.
    pub dividers: usize,
}

impl Diagram {
    /// The direction of the root document: its last `direction`.
    pub fn direction(&self) -> &str {
        direction(&self.doc)
    }
}

/// The direction of a document: its last `direction`, or TB.
pub fn direction(doc: &[Stmt]) -> &str {
    doc.iter()
        .rev()
        .find_map(|s| match s {
            Stmt::Dir(d) => Some(d.as_str()),
            _ => None,
        })
        .unwrap_or("TB")
}

struct Parser {
    /// The documents being filled, innermost last; each but the root is
    /// the doc of the last statement of the one before.
    stack: Vec<Vec<Stmt>>,
    /// A multiline note being read: its state, side, and lines.
    note: Option<(String, bool, Vec<String>)>,
    states: usize,
    edges: usize,
    dividers: usize,
}

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let Some((header, body)) = lines.split_first() else {
        return Err(Error::syntax(1, "expected a stateDiagram header"));
    };
    let mut fields = header.text.split_whitespace();
    if !matches!(fields.next(), Some("stateDiagram" | "stateDiagram-v2")) || fields.next().is_some()
    {
        return Err(Error::syntax(header.num, "expected a stateDiagram header"));
    }
    let mut p = Parser {
        stack: vec![Vec::new()],
        note: None,
        states: 0,
        edges: 0,
        dividers: 0,
    };
    for line in body {
        p.line(line)?;
    }
    let last = lines.last().map_or(1, |l| l.num);
    if p.note.is_some() {
        return Err(Error::syntax(last, "a note has no end note"));
    }
    if p.stack.len() > 1 {
        return Err(Error::syntax(last, "a composite state has no closing }"));
    }
    Ok(Diagram {
        doc: p.stack.pop().unwrap_or_default(),
        dividers: p.dividers,
    })
}

/// A statement without the `:::class` suffixes of its states, which only
/// style them.
fn without_classes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(":::") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 3..];
        let end = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// A state id as written, without a `:::class` suffix.
fn id_of(s: &str) -> &str {
    let s = s.trim();
    s.split(":::").next().unwrap_or(s).trim()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '{' | '}' | '"'))
}

impl Parser {
    fn doc(&mut self) -> &mut Vec<Stmt> {
        self.stack.last_mut().expect("the root document")
    }

    fn add(&mut self, stmt: Stmt) -> Result<(), Error> {
        self.states += 1;
        if self.states > MAX_NODES * 4 {
            return Err(Error::limit("too many states"));
        }
        self.doc().push(stmt);
        Ok(())
    }

    fn line(&mut self, l: &Line) -> Result<(), Error> {
        let text = l.text.split("%%").next().unwrap_or("").trim();
        if text.is_empty() {
            return Ok(());
        }
        if let Some((id, left, lines)) = &mut self.note {
            if text.eq_ignore_ascii_case("end note") {
                let note = Note {
                    left: *left,
                    text: lines.join("\n"),
                };
                let mut state = State::new(id);
                state.note = Some(note);
                self.note = None;
                return self.add(Stmt::State(state));
            }
            lines.push(text.to_string());
            return Ok(());
        }
        let first = text.split_whitespace().next().unwrap_or("");
        match first {
            "}" => self.close(l),
            "--" if text == "--" => {
                self.dividers += 1;
                let mut state = State::new(&format!("divider-id-{}", self.dividers));
                state.kind = Kind::Divider;
                self.add(Stmt::State(state))
            }
            "direction" => {
                let dir = text.split_whitespace().nth(1).unwrap_or("");
                if !matches!(dir, "TB" | "BT" | "LR" | "RL") {
                    return Err(Error::syntax(l.num, &format!("unknown direction {dir}")));
                }
                self.doc().push(Stmt::Dir(dir.to_string()));
                Ok(())
            }
            "state" => self.state(l, text["state".len()..].trim()),
            "classDef" | "class" | "style" | "click" | "scale" | "accTitle:" | "accDescr:"
            | "accTitle" | "accDescr" | "hide" => Ok(()),
            _ if first.eq_ignore_ascii_case("note") => self.note(l, text[first.len()..].trim()),
            _ => self.statement(l, text),
        }
    }

    fn close(&mut self, l: &Line) -> Result<(), Error> {
        if self.stack.len() < 2 {
            return Err(Error::syntax(l.num, "} without a composite state"));
        }
        let inner = self.stack.pop().unwrap_or_default();
        if let Some(Stmt::State(state)) = self.doc().last_mut() {
            state.doc = Some(inner);
        }
        Ok(())
    }

    /// Opens a composite: the state takes the statements up to its `}`.
    fn open(&mut self, l: &Line, state: State) -> Result<(), Error> {
        if self.stack.len() > MAX_NESTING {
            return Err(Error::limit("composite states nest too deeply"));
        }
        let _ = l;
        self.add(Stmt::State(state))?;
        self.stack.push(Vec::new());
        Ok(())
    }

    /// `state "Text" as id`, `state id {`, `state id <<fork>>`.
    fn state(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        let bad = || Error::syntax(l.num, "invalid state statement");
        let (rest, opens) = match rest.strip_suffix('{') {
            Some(r) => (r.trim(), true),
            None => (rest, false),
        };
        if let Some(quoted) = rest.strip_prefix('"') {
            let (text, after) = quoted.split_once('"').ok_or_else(bad)?;
            let id = after.trim().strip_prefix("as").ok_or_else(bad)?.trim();
            let id = id_of(id);
            if !valid_id(id.split(':').next().unwrap_or("")) {
                return Err(bad());
            }
            let mut state = State::new(id);
            if opens {
                if !text.is_empty() {
                    state.description = Description::One(text.to_string());
                }
                return self.open(l, state);
            }
            state.description = match id.split_once(':') {
                Some((id, more)) => {
                    state.id = id.to_string();
                    Description::Many(vec![text.trim().to_string(), more.to_string()])
                }
                None => Description::One(text.trim().to_string()),
            };
            return self.add(Stmt::State(state));
        }
        let (id, kind) = match rest.split_once("<<") {
            Some((id, kind)) => (id.trim(), Some(kind.trim_end_matches(">>").trim())),
            None => match rest.split_once("[[") {
                Some((id, kind)) => (id.trim(), Some(kind.trim_end_matches("]]").trim())),
                None => (rest, None),
            },
        };
        let id = id_of(id);
        if !valid_id(id) {
            return Err(bad());
        }
        let mut state = State::new(id);
        match kind {
            Some("fork") => state.kind = Kind::Fork,
            Some("join") => state.kind = Kind::Join,
            Some("choice") => state.kind = Kind::Choice,
            Some(other) => {
                return Err(Error::syntax(
                    l.num,
                    &format!("unknown state type <<{other}>>"),
                ));
            }
            None if opens => return self.open(l, state),
            // a bare `state id` changes nothing in Mermaid.
            None => return Ok(()),
        }
        self.add(Stmt::State(state))
    }

    /// `note left of A : text`, or the first line of a multiline note.
    fn note(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        let lower = rest.to_ascii_lowercase();
        let (left, after) = if lower.starts_with("left of") {
            (true, &rest["left of".len()..])
        } else if lower.starts_with("right of") {
            (false, &rest["right of".len()..])
        } else if rest.starts_with('"') {
            // a floating note changes nothing in Mermaid.
            return Ok(());
        } else {
            return Err(Error::syntax(l.num, "invalid note"));
        };
        let (id, text) = match after.split_once(':') {
            Some((id, text)) => (id_of(id), Some(text.trim())),
            None => (id_of(after), None),
        };
        if !valid_id(id) {
            return Err(Error::syntax(l.num, "invalid note"));
        }
        if let Some(text) = text {
            let mut state = State::new(id);
            state.note = Some(Note {
                left,
                text: text.to_string(),
            });
            return self.add(Stmt::State(state));
        }
        self.note = Some((id.to_string(), left, Vec::new()));
        Ok(())
    }

    /// `A --> B : label`, or `A : description`, or a bare state.
    fn statement(&mut self, l: &Line, text: &str) -> Result<(), Error> {
        let bad = || Error::syntax(l.num, "invalid or unsupported state statement");
        let text = &without_classes(text);
        if let Some((a, rest)) = text.split_once("-->") {
            let (b, label) = match rest.split_once(':') {
                Some((b, label)) => (b, label.trim()),
                None => (rest, ""),
            };
            let (a, b) = (id_of(a), id_of(b));
            if !valid_id(a) || !valid_id(b) {
                return Err(bad());
            }
            self.edges += 1;
            if self.edges > MAX_EDGES {
                return Err(Error::limit("too many transitions"));
            }
            return self.add(Stmt::Relation(
                State::new(a),
                State::new(b),
                label.to_string(),
            ));
        }
        let (id, description) = match text.split_once(':') {
            Some((id, d)) => (id_of(id), Some(d.trim())),
            None => (id_of(text), None),
        };
        if !valid_id(id) {
            return Err(bad());
        }
        let mut state = State::new(id);
        if let Some(d) = description.filter(|d| !d.is_empty()) {
            state.description = Description::One(d.to_string());
        }
        self.add(Stmt::State(state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;

    fn diagram(source: &str) -> Diagram {
        parse(&prepare(source).expect("prepares")).expect("parses")
    }

    #[test]
    fn reads_transitions_composites_and_notes() {
        let d = diagram(
            "stateDiagram-v2\n  [*] --> Draft\n  Draft --> Submitted : submit\n  state Review {\n    [*] --> Screening\n  }\n  note right of Draft\n    two\n    lines\n  end note\n  state f <<fork>>\n  direction LR\n",
        );
        assert_eq!(d.direction(), "LR");
        assert!(matches!(&d.doc[1], Stmt::Relation(a, b, label)
            if a.id == "Draft" && b.id == "Submitted" && label == "submit"));
        assert!(matches!(&d.doc[2], Stmt::State(s) if s.id == "Review"
            && matches!(&s.doc, Some(inner) if inner.len() == 1)));
        assert!(matches!(&d.doc[3], Stmt::State(s)
            if s.note == Some(Note { left: false, text: "two\nlines".into() })));
        assert!(matches!(&d.doc[4], Stmt::State(s) if s.kind == Kind::Fork));
    }

    #[test]
    fn reads_descriptions() {
        let d = diagram(
            "stateDiagram\n  state \"Long name\" as s2\n  s3 : waits here\n  state \"A\" as s4:more\n",
        );
        assert!(
            matches!(&d.doc[0], Stmt::State(s) if s.description == Description::One("Long name".into()))
        );
        assert!(matches!(&d.doc[1], Stmt::State(s) if s.id == "s3"
            && s.description == Description::One("waits here".into())));
        assert!(matches!(&d.doc[2], Stmt::State(s) if s.id == "s4"
            && s.description == Description::Many(vec!["A".into(), "more".into()])));
    }

    #[test]
    fn reports_what_is_wrong() {
        let error = |s: &str| {
            parse(&prepare(s).expect("prepares"))
                .expect_err("fails")
                .to_string()
        };
        assert_eq!(
            error("stateDiagram\n  state A {\n  B --> C"),
            "line 3: a composite state has no closing }"
        );
        assert_eq!(
            error("stateDiagram\n  }"),
            "line 2: } without a composite state"
        );
        assert_eq!(
            error("stateDiagram\n  state x <<loop>>"),
            "line 2: unknown state type <<loop>>"
        );
    }
}
