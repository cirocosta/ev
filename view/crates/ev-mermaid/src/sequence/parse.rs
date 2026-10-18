//! Sequence diagram syntax: participants and actors, messages with
//! activations, notes, fragments, autonumbering, boxes, and a title.
//!
//! The statements, their checks, and the limits follow edson's
//! `sequence.go` (MIT, see NOTICE). Beyond edson: `box` groups,
//! `rect` highlights, bidirectional arrows, quoted aliases, and messages
//! without text.

use std::collections::HashMap;

use crate::Error;
use crate::source::{Line, MAX_EDGES, MAX_EVENTS, MAX_NESTING, MAX_NODES};

#[derive(Debug, Clone, PartialEq)]
pub struct Participant {
    pub id: String,
    pub label: String,
    pub actor: bool,
    pub declared: bool,
    pub boxed: Option<usize>,
}

/// What a message's line ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    None,
    Arrow,
    Cross,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrow {
    pub dotted: bool,
    pub head: Head,
    /// Heads at both ends.
    pub both: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    LeftOf,
    RightOf,
    Over,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Message {
        from: usize,
        to: usize,
        text: String,
        arrow: Arrow,
        /// The number shown beside it, when numbering is on.
        number: Option<u32>,
    },
    Activate(usize),
    Deactivate(usize),
    Note {
        a: usize,
        b: usize,
        placement: Placement,
        text: String,
    },
    /// The start of a fragment: its kind (`loop`, `alt`, ..., `rect`) and
    /// condition.
    Start {
        kind: String,
        text: String,
    },
    /// `else`, `and`, or `option`, with its condition.
    Divider {
        text: String,
    },
    End,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoxGroup {
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diagram {
    pub title: String,
    pub participants: Vec<Participant>,
    pub events: Vec<Event>,
    pub boxes: Vec<BoxGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Fragment(usize),
    Box,
}

#[derive(Default)]
struct Parser {
    d: Diagram,
    ids: HashMap<String, usize>,
    stack: Vec<Open>,
    /// The kind of each open fragment, by its index in the stack.
    kinds: Vec<String>,
    active: HashMap<usize, usize>,
    messages: usize,
    numbered: bool,
    number: u32,
    step: u32,
    current_box: Option<usize>,
}

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let Some((header, body)) = lines.split_first() else {
        return Err(Error::syntax(1, "expected a sequenceDiagram header"));
    };
    if header.text != "sequenceDiagram" {
        return Err(Error::syntax(
            header.num,
            "expected a sequenceDiagram header",
        ));
    }
    let mut p = Parser {
        number: 1,
        step: 1,
        ..Parser::default()
    };
    for line in body {
        p.statement(line)?;
    }
    let last = lines.last().map_or(1, |l| l.num);
    if p.stack.iter().any(|o| matches!(o, Open::Fragment(_))) {
        return Err(Error::syntax(last, "a fragment has no end"));
    }
    if !p.stack.is_empty() {
        return Err(Error::syntax(last, "a box has no end"));
    }
    if p.active.values().any(|&depth| depth > 0) {
        return Err(Error::syntax(last, "an activation has no end"));
    }
    Ok(p.d)
}

fn is_id(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s)
}

/// Arrows, longest first so that a prefix does not match early.
const ARROWS: [(&str, Arrow); 10] = [
    (
        "<<-->>",
        Arrow {
            dotted: true,
            head: Head::Arrow,
            both: true,
        },
    ),
    (
        "<<->>",
        Arrow {
            dotted: false,
            head: Head::Arrow,
            both: true,
        },
    ),
    (
        "-->>",
        Arrow {
            dotted: true,
            head: Head::Arrow,
            both: false,
        },
    ),
    (
        "->>",
        Arrow {
            dotted: false,
            head: Head::Arrow,
            both: false,
        },
    ),
    (
        "--x",
        Arrow {
            dotted: true,
            head: Head::Cross,
            both: false,
        },
    ),
    (
        "-x",
        Arrow {
            dotted: false,
            head: Head::Cross,
            both: false,
        },
    ),
    (
        "--)",
        Arrow {
            dotted: true,
            head: Head::Open,
            both: false,
        },
    ),
    (
        "-)",
        Arrow {
            dotted: false,
            head: Head::Open,
            both: false,
        },
    ),
    (
        "-->",
        Arrow {
            dotted: true,
            head: Head::None,
            both: false,
        },
    ),
    (
        "->",
        Arrow {
            dotted: false,
            head: Head::None,
            both: false,
        },
    ),
];

impl Parser {
    fn statement(&mut self, l: &Line) -> Result<(), Error> {
        let text = l.text.as_str();
        let command = text.split_whitespace().next().unwrap_or("");
        let rest = text[command.len()..].trim();
        match command {
            "participant" | "actor" => self.declare(l, rest, command == "actor"),
            "autonumber" => self.autonumber(l, rest),
            "activate" | "deactivate" => {
                if !is_id(rest) {
                    return Err(Error::syntax(l.num, "expected a participant to activate"));
                }
                let i = self.participant(rest)?;
                self.change_activation(l, i, command == "activate")
            }
            "loop" | "alt" | "opt" | "par" | "critical" | "break" | "rect" => {
                self.fragment(command, rest)
            }
            "box" => self.open_box(l, rest),
            "end" if rest.is_empty() => self.end(l),
            "else" | "and" | "option" => self.divider(l, command, rest),
            "title" | "title:" => {
                if rest.is_empty() || !self.d.title.is_empty() {
                    return Err(Error::syntax(l.num, "expected one nonempty title"));
                }
                self.d.title = rest.to_string();
                Ok(())
            }
            "autonumber:" | "accTitle:" | "accDescr:" => Ok(()),
            _ if command.eq_ignore_ascii_case("note") => self.note(l, rest),
            _ => self.message(l),
        }
    }

    fn participant(&mut self, id: &str) -> Result<usize, Error> {
        if let Some(&i) = self.ids.get(id) {
            return Ok(i);
        }
        if self.d.participants.len() >= MAX_NODES {
            return Err(Error::limit("too many participants"));
        }
        let i = self.d.participants.len();
        self.ids.insert(id.to_string(), i);
        self.d.participants.push(Participant {
            id: id.to_string(),
            label: id.to_string(),
            actor: false,
            declared: false,
            boxed: self.current_box,
        });
        Ok(i)
    }

    fn add(&mut self, event: Event) -> Result<(), Error> {
        if self.d.events.len() >= MAX_EVENTS {
            return Err(Error::limit("too many sequence events"));
        }
        self.d.events.push(event);
        Ok(())
    }

    fn declare(&mut self, l: &Line, rest: &str, actor: bool) -> Result<(), Error> {
        let (id, alias) = match rest.split_once(" as ") {
            Some((id, alias)) => (id.trim(), Some(unquote(alias))),
            None => (rest, None),
        };
        if !is_id(id) || alias.is_some_and(str::is_empty) {
            return Err(Error::syntax(l.num, "invalid participant declaration"));
        }
        let i = self.participant(id)?;
        let p = &mut self.d.participants[i];
        if p.declared {
            return Err(Error::syntax(l.num, &format!("{id} is declared twice")));
        }
        p.declared = true;
        p.actor = actor;
        p.boxed = self.current_box;
        if let Some(alias) = alias {
            p.label = alias.to_string();
        }
        Ok(())
    }

    fn autonumber(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() > 2 {
            return Err(Error::syntax(l.num, "invalid autonumber arguments"));
        }
        if fields == ["off"] {
            self.numbered = false;
            return Ok(());
        }
        let mut values = [1u32, 1];
        for (i, s) in fields.iter().enumerate() {
            values[i] = s.parse().ok().filter(|&n| n <= 1_000_000).ok_or_else(|| {
                Error::syntax(l.num, "autonumber takes integers between 0 and 1000000")
            })?;
        }
        self.numbered = true;
        self.number = values[0];
        self.step = values[1];
        Ok(())
    }

    fn change_activation(&mut self, l: &Line, i: usize, on: bool) -> Result<(), Error> {
        let depth = self.active.entry(i).or_insert(0);
        if on {
            if *depth >= MAX_NESTING {
                return Err(Error::limit("activations nest too deeply"));
            }
            *depth += 1;
            self.add(Event::Activate(i))
        } else {
            if *depth == 0 {
                let id = &self.d.participants[i].id;
                return Err(Error::syntax(l.num, &format!("{id} is not active")));
            }
            *depth -= 1;
            self.add(Event::Deactivate(i))
        }
    }

    fn message(&mut self, l: &Line) -> Result<(), Error> {
        let bad = || Error::syntax(l.num, "invalid or unsupported sequence statement");
        let text = l.text.as_str();
        let from_len = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .ok_or_else(bad)?;
        let from = &text[..from_len];
        let rest = text[from_len..].trim_start();
        let (arrow, rest) = ARROWS
            .iter()
            .find_map(|(token, arrow)| rest.strip_prefix(token).map(|r| (*arrow, r.trim_start())))
            .ok_or_else(bad)?;
        let (change, rest) = match rest.chars().next() {
            Some(c @ ('+' | '-')) => (Some(c), rest[1..].trim_start()),
            _ => (None, rest),
        };
        let (to, words) = match rest.split_once(':') {
            Some((to, words)) => (to.trim(), words.trim()),
            None => (rest.trim(), ""),
        };
        if !is_id(from) || !is_id(to) {
            return Err(bad());
        }
        if self.messages >= MAX_EDGES {
            return Err(Error::limit("too many sequence messages"));
        }
        self.messages += 1;
        let a = self.participant(from)?;
        let b = self.participant(to)?;
        let number = self.numbered.then_some(self.number);
        if self.numbered {
            self.number = self.number.saturating_add(self.step);
        }
        self.add(Event::Message {
            from: a,
            to: b,
            text: words.to_string(),
            arrow,
            number,
        })?;
        match change {
            Some('+') => self.change_activation(l, b, true),
            Some(_) => self.change_activation(l, a, false),
            None => Ok(()),
        }
    }

    fn note(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        let bad = || Error::syntax(l.num, "invalid note");
        let (place, text) = rest.split_once(':').ok_or_else(bad)?;
        let lower = place.trim().to_ascii_lowercase();
        let (placement, who) = if let Some(who) = lower.strip_prefix("left of") {
            (Placement::LeftOf, who)
        } else if let Some(who) = lower.strip_prefix("right of") {
            (Placement::RightOf, who)
        } else if let Some(who) = lower.strip_prefix("over") {
            (Placement::Over, who)
        } else {
            return Err(bad());
        };
        // the names keep their case: cut them from the original text.
        let offset = place.trim().len() - who.len();
        let who = &place.trim()[offset..];
        let names: Vec<&str> = who.split(',').map(str::trim).collect();
        if names.len() > 2 || names.iter().any(|n| !is_id(n)) {
            return Err(bad());
        }
        if names.len() == 2 && placement != Placement::Over {
            return Err(Error::syntax(
                l.num,
                "a note on two participants goes over them",
            ));
        }
        let a = self.participant(names[0])?;
        let b = match names.get(1) {
            Some(n) => self.participant(n)?,
            None => a,
        };
        self.add(Event::Note {
            a,
            b,
            placement,
            text: text.trim().to_string(),
        })
    }

    fn fragment(&mut self, kind: &str, rest: &str) -> Result<(), Error> {
        if self.stack.len() >= MAX_NESTING {
            return Err(Error::limit("fragments nest too deeply"));
        }
        // a rect's argument is its color, which the theme replaces.
        let text = if kind == "rect" { "" } else { rest };
        self.add(Event::Start {
            kind: kind.to_string(),
            text: text.to_string(),
        })?;
        self.kinds.push(kind.to_string());
        self.stack.push(Open::Fragment(self.kinds.len() - 1));
        Ok(())
    }

    fn open_box(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        if self.current_box.is_some() {
            return Err(Error::syntax(l.num, "boxes do not nest"));
        }
        self.d.boxes.push(BoxGroup {
            title: box_title(rest).to_string(),
        });
        self.current_box = Some(self.d.boxes.len() - 1);
        self.stack.push(Open::Box);
        Ok(())
    }

    fn end(&mut self, l: &Line) -> Result<(), Error> {
        match self.stack.pop() {
            Some(Open::Fragment(_)) => {
                self.kinds.pop();
                self.add(Event::End)
            }
            Some(Open::Box) => {
                self.current_box = None;
                Ok(())
            }
            None => Err(Error::syntax(l.num, "end without a fragment")),
        }
    }

    fn divider(&mut self, l: &Line, kind: &str, rest: &str) -> Result<(), Error> {
        let Some(Open::Fragment(_)) = self.stack.last() else {
            return Err(Error::syntax(l.num, &format!("{kind} outside a fragment")));
        };
        let open = self.kinds.last().map_or("", String::as_str);
        let expected = match kind {
            "else" => "alt",
            "and" => "par",
            _ => "critical",
        };
        if open != expected {
            return Err(Error::syntax(
                l.num,
                &format!("{kind} belongs in {expected}, not {open}"),
            ));
        }
        self.add(Event::Divider {
            text: rest.to_string(),
        })
    }
}

/// A box's title, past the color it may start with, which the theme
/// replaces.
fn box_title(rest: &str) -> &str {
    for function in ["rgba(", "rgb(", "hsla(", "hsl("] {
        if let Some(after) = rest.strip_prefix(function) {
            return after.split_once(')').map_or("", |(_, t)| t).trim();
        }
    }
    let (first, after) = rest.split_once(' ').unwrap_or((rest, ""));
    if first.starts_with('#') || first == "transparent" || is_color(first) {
        after.trim()
    } else {
        rest
    }
}

/// CSS color names a box may start with.
fn is_color(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "aqua"
            | "black"
            | "blue"
            | "fuchsia"
            | "gray"
            | "grey"
            | "green"
            | "lime"
            | "maroon"
            | "navy"
            | "olive"
            | "orange"
            | "purple"
            | "red"
            | "silver"
            | "teal"
            | "white"
            | "yellow"
            | "lightblue"
            | "lightgreen"
            | "lightgrey"
            | "lightgray"
            | "pink"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;

    fn diagram(source: &str) -> Diagram {
        parse(&prepare(source).expect("prepares")).expect("parses")
    }

    fn error(source: &str) -> String {
        parse(&prepare(source).expect("prepares"))
            .expect_err("fails")
            .to_string()
    }

    #[test]
    fn parses_participants_messages_and_activations() {
        let d = diagram(
            "sequenceDiagram\n  autonumber\n  actor U as User\n  participant W as \"Web app\"\n  U->>+W: Order\n  W-->>-U: Done\n  W->W\n",
        );
        let ps: Vec<_> = d
            .participants
            .iter()
            .map(|p| (p.id.as_str(), p.label.as_str(), p.actor))
            .collect();
        assert_eq!(ps, [("U", "User", true), ("W", "Web app", false)]);
        assert_eq!(d.events.len(), 5);
        assert!(
            matches!(&d.events[0], Event::Message { text, number: Some(1), arrow, .. }
            if text == "Order" && arrow.head == Head::Arrow && !arrow.dotted)
        );
        assert_eq!(d.events[1], Event::Activate(1));
        assert_eq!(d.events[3], Event::Deactivate(1));
        assert!(
            matches!(&d.events[4], Event::Message { from: 1, to: 1, number: Some(3), arrow, .. }
            if arrow.head == Head::None)
        );
    }

    #[test]
    fn parses_notes_fragments_and_boxes() {
        let d = diagram(
            "sequenceDiagram\n  box Aqua Front end\n    participant A\n  end\n  participant B\n  Note over A,B: hello\n  loop Every minute\n    alt ok\n      A->>B: x\n    else failed\n      A-xB: y\n    end\n  end\n  rect rgb(0, 0, 0)\n    B--)A: z\n  end\n",
        );
        assert_eq!(
            d.boxes,
            [BoxGroup {
                title: "Front end".into()
            }]
        );
        assert_eq!(d.participants[0].boxed, Some(0));
        assert_eq!(d.participants[1].boxed, None);
        assert!(
            matches!(&d.events[0], Event::Note { a: 0, b: 1, placement: Placement::Over, text } if text == "hello")
        );
        let kinds: Vec<_> = d
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Start { kind, text } => Some(format!("{kind}:{text}")),
                Event::Divider { text } => Some(format!("|{text}")),
                Event::End => Some("end".into()),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "loop:Every minute",
                "alt:ok",
                "|failed",
                "end",
                "end",
                "rect:",
                "end"
            ]
        );
    }

    #[test]
    fn reports_what_is_wrong() {
        assert_eq!(
            error("sequenceDiagram\nA=>B: x"),
            "line 2: invalid or unsupported sequence statement"
        );
        assert_eq!(
            error("sequenceDiagram\nloop x\nA->>B: y"),
            "line 3: a fragment has no end"
        );
        assert_eq!(
            error("sequenceDiagram\nopt x\nelse y\nend"),
            "line 3: else belongs in alt, not opt"
        );
        assert_eq!(
            error("sequenceDiagram\ndeactivate A"),
            "line 2: A is not active"
        );
        assert_eq!(
            error("sequenceDiagram\nA->>+B: x"),
            "line 2: an activation has no end"
        );
        assert_eq!(
            error("sequenceDiagram\nNote left of A,B: x"),
            "line 2: a note on two participants goes over them"
        );
    }
}
