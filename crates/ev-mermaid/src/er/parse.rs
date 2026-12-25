//! ER diagram syntax: entities with attribute tables and aliases, and
//! relationships with crow's-foot cardinalities in symbol or word form.
//!
//! What the statements mean follows Pele's `src/diagrams/er/db.ts` and
//! the cardinality words of its `lexer.ts` (MIT, see NOTICE); its
//! tokenizer is not ported. Styling statements (`classDef`, `class`,
//! `style`), accessibility titles, and subgraphs' styling are accepted
//! and change nothing.

use std::collections::HashMap;

use crate::Error;
use crate::source::{
    Line, MAX_EDGES, MAX_NESTING, MAX_NODES, is_accessibility_line, without_classes,
};

/// How many of an entity a relationship end allows. The names are
/// Mermaid's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cardinality {
    ZeroOrOne,
    ZeroOrMore,
    OneOrMore,
    OnlyOne,
    MdParent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub kind: String,
    pub name: String,
    pub keys: Vec<String>,
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    pub name: String,
    pub alias: String,
    pub attributes: Vec<Attribute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    /// Indices into the entities.
    pub a: usize,
    pub b: usize,
    pub label: String,
    /// The cardinality at a's end of the line, and at b's.
    pub at_a: Cardinality,
    pub at_b: Cardinality,
    /// Identifying relationships are drawn solid; the others dashed.
    pub identifying: bool,
}

/// A subgraph: its id, title, direction, and the names it holds, in the
/// order subgraphs close (inner ones first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub title: String,
    pub dir: Option<String>,
    pub nodes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diagram {
    pub direction: String,
    pub entities: Vec<Entity>,
    pub relationships: Vec<Relationship>,
    pub groups: Vec<Group>,
}

const CARDINALITIES: [(&str, Cardinality); 22] = [
    ("one or zero", Cardinality::ZeroOrOne),
    ("one or more", Cardinality::OneOrMore),
    ("one or many", Cardinality::OneOrMore),
    ("only one", Cardinality::OnlyOne),
    ("zero or one", Cardinality::ZeroOrOne),
    ("zero or more", Cardinality::ZeroOrMore),
    ("zero or many", Cardinality::ZeroOrMore),
    ("many(0)", Cardinality::ZeroOrMore),
    ("many(1)", Cardinality::OneOrMore),
    ("many", Cardinality::ZeroOrMore),
    ("one", Cardinality::OnlyOne),
    ("0+", Cardinality::ZeroOrMore),
    ("1+", Cardinality::OneOrMore),
    ("|o", Cardinality::ZeroOrOne),
    ("o|", Cardinality::ZeroOrOne),
    ("||", Cardinality::OnlyOne),
    ("}o", Cardinality::ZeroOrMore),
    ("o{", Cardinality::ZeroOrMore),
    ("}|", Cardinality::OneOrMore),
    ("|{", Cardinality::OneOrMore),
    ("u", Cardinality::MdParent),
    ("1", Cardinality::OnlyOne),
];

const LINKS: [(&str, bool); 6] = [
    ("optionally to", false),
    ("to", true),
    ("--", true),
    ("..", false),
    (".-", false),
    ("-.", false),
];

/// Whether `token` is at the start of `s`, case-insensitively, and a word
/// token ends at a word boundary.
fn starts(s: &str, token: &str) -> bool {
    let n = token.len();
    if s.len() < n || !s.is_char_boundary(n) || !s[..n].eq_ignore_ascii_case(token) {
        return false;
    }
    let wordy = token.chars().last().is_some_and(char::is_alphanumeric);
    !wordy
        || !s[n..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn cardinality(s: &str) -> Option<(Cardinality, &str)> {
    CARDINALITIES
        .iter()
        .find(|(token, _)| starts(s, token))
        .map(|&(token, c)| (c, s[token.len()..].trim_start()))
}

fn link(s: &str) -> Option<(bool, &str)> {
    LINKS
        .iter()
        .find(|(token, _)| starts(s, token))
        .map(|&(token, id)| (id, s[token.len()..].trim_start()))
}

/// An entity's name at the start of `s`, quoted or not, with an alias in
/// brackets, and what follows.
fn entity(s: &str) -> Option<(String, String, &str)> {
    let s = s.trim_start();
    let (name, rest) = if let Some(quoted) = s.strip_prefix('"') {
        let end = quoted.find('"')?;
        (quoted[..end].to_string(), &quoted[end + 1..])
    } else {
        let n = s
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(s.len());
        // a name may not end in a hyphen that starts a link.
        let n = s[..n].trim_end_matches('-').len();
        if n == 0 {
            return None;
        }
        (s[..n].to_string(), &s[n..])
    };
    if let Some(bracket) = rest.strip_prefix('[') {
        let end = bracket.find(']')?;
        let alias = bracket[..end].trim().trim_matches('"').to_string();
        return Some((name, alias, &bracket[end + 1..]));
    }
    Some((name, String::new(), rest))
}

/// A subgraph being read: its id, title, direction, and what its
/// statements named.
struct Frame {
    id: String,
    title: String,
    dir: Option<String>,
    list: Vec<String>,
}

struct Parser {
    d: Diagram,
    ids: HashMap<String, usize>,
    /// The entity whose attribute block is open.
    open: Option<usize>,
    frames: Vec<Frame>,
    /// Names a subgraph already holds; a name belongs to the first.
    claimed: std::collections::HashSet<String>,
}

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let Some((header, body)) = lines.split_first() else {
        return Err(Error::syntax(1, "expected an erDiagram header"));
    };
    if header.text != "erDiagram" {
        return Err(Error::syntax(header.num, "expected an erDiagram header"));
    }
    let mut p = Parser {
        d: Diagram {
            direction: "TB".into(),
            ..Diagram::default()
        },
        ids: HashMap::new(),
        open: None,
        frames: Vec::new(),
        claimed: std::collections::HashSet::new(),
    };
    for line in body {
        p.line(line)?;
    }
    let last = lines.last().map_or(1, |l| l.num);
    if p.open.is_some() {
        return Err(Error::syntax(
            last,
            "an entity's attributes have no closing }",
        ));
    }
    if !p.frames.is_empty() {
        return Err(Error::syntax(last, "a subgraph has no end"));
    }
    Ok(p.d)
}

impl Parser {
    fn entity(&mut self, name: &str, alias: &str) -> Result<usize, Error> {
        if let Some(&i) = self.ids.get(name) {
            if self.d.entities[i].alias.is_empty() && !alias.is_empty() {
                self.d.entities[i].alias = alias.to_string();
            }
            return Ok(i);
        }
        if self.d.entities.len() >= MAX_NODES {
            return Err(Error::limit("too many entities"));
        }
        self.ids.insert(name.to_string(), self.d.entities.len());
        self.d.entities.push(Entity {
            name: name.to_string(),
            alias: alias.to_string(),
            attributes: Vec::new(),
        });
        Ok(self.d.entities.len() - 1)
    }

    fn line(&mut self, l: &Line) -> Result<(), Error> {
        let text = l.text.split("%%").next().unwrap_or("").trim();
        if text.is_empty() {
            return Ok(());
        }
        if let Some(e) = self.open {
            if text == "}" {
                self.open = None;
                return Ok(());
            }
            let attribute =
                attribute(text).ok_or_else(|| Error::syntax(l.num, "invalid attribute"))?;
            self.d.entities[e].attributes.push(attribute);
            return Ok(());
        }
        if is_accessibility_line(text) {
            return Ok(());
        }
        let first = text.split_whitespace().next().unwrap_or("");
        match first {
            "direction" => {
                let dir = text.split_whitespace().nth(1).unwrap_or("");
                if !matches!(dir, "TB" | "BT" | "LR" | "RL") {
                    return Err(Error::syntax(l.num, &format!("unknown direction {dir}")));
                }
                match self.frames.last_mut() {
                    Some(frame) => frame.dir = Some(dir.to_string()),
                    None => self.d.direction = dir.to_string(),
                }
                Ok(())
            }
            "subgraph" => self.open_group(l, text["subgraph".len()..].trim()),
            "end" if text == "end" => self.close_group(l),
            "classDef" | "class" | "style" | "title" => Ok(()),
            _ => self.statement(l, text),
        }
    }

    fn open_group(&mut self, l: &Line, rest: &str) -> Result<(), Error> {
        if self.frames.len() >= MAX_NESTING {
            return Err(Error::limit("subgraphs nest too deeply"));
        }
        let (id, _, after) =
            entity(rest).ok_or_else(|| Error::syntax(l.num, "a subgraph needs a name"))?;
        let after = after.trim();
        let title = match after.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            Some(title) => title.trim().trim_matches('"').to_string(),
            None => id.clone(),
        };
        self.frames.push(Frame {
            id,
            title,
            dir: None,
            list: Vec::new(),
        });
        Ok(())
    }

    fn close_group(&mut self, l: &Line) -> Result<(), Error> {
        let frame = self
            .frames
            .pop()
            .ok_or_else(|| Error::syntax(l.num, "end without a subgraph"))?;
        let mut seen = std::collections::HashSet::new();
        let nodes: Vec<String> = frame
            .list
            .into_iter()
            .filter(|n| seen.insert(n.clone()) && !self.claimed.contains(n))
            .collect();
        self.claimed.extend(nodes.iter().cloned());
        if let Some(parent) = self.frames.last_mut() {
            parent.list.push(frame.id.clone());
        }
        self.d.groups.push(Group {
            id: frame.id,
            title: frame.title,
            dir: frame.dir,
            nodes,
        });
        Ok(())
    }

    /// Records that the open subgraph names `name`.
    fn named(&mut self, name: &str) {
        if let Some(frame) = self.frames.last_mut() {
            frame.list.push(name.to_string());
        }
    }

    /// `A ||--o{ B : label`, `A {`, or a bare entity.
    fn statement(&mut self, l: &Line, text: &str) -> Result<(), Error> {
        let bad = || Error::syntax(l.num, "invalid or unsupported ER statement");
        let text = &without_classes(text);
        let (name, alias, rest) = entity(text).ok_or_else(bad)?;
        let rest = rest.trim();
        if rest.is_empty() {
            self.entity(&name, &alias)?;
            self.named(&name);
            return Ok(());
        }
        if rest == "{" || rest == "{}" {
            let e = self.entity(&name, &alias)?;
            self.named(&name);
            self.open = (rest == "{").then_some(e);
            return Ok(());
        }
        let (at_a, rest) = cardinality(rest).ok_or_else(bad)?;
        let (identifying, rest) = link(rest).ok_or_else(bad)?;
        let (at_b, rest) = cardinality(rest).ok_or_else(bad)?;
        let (other, other_alias, rest) = entity(rest).ok_or_else(bad)?;
        let label = match rest.trim().strip_prefix(':') {
            Some(label) => label.trim().trim_matches('"').to_string(),
            None if rest.trim().is_empty() => String::new(),
            None => return Err(bad()),
        };
        if self.d.relationships.len() >= MAX_EDGES {
            return Err(Error::limit("too many relationships"));
        }
        let a = self.entity(&name, &alias)?;
        let b = self.entity(&other, &other_alias)?;
        self.named(&name);
        self.named(&other);
        self.d.relationships.push(Relationship {
            a,
            b,
            label,
            at_a,
            at_b,
            identifying,
        });
        Ok(())
    }
}

/// `type name [PK, FK] ["comment"]`.
fn attribute(text: &str) -> Option<Attribute> {
    let (before, comment) = match text.split_once('"') {
        Some((before, after)) => (before, after.trim_end().trim_end_matches('"')),
        None => (text, ""),
    };
    // a type may hold commas (`Map~string,int~`); keys are split by them.
    let mut words = before.split_whitespace();
    let kind = words.next()?.to_string();
    let name = words.next()?.to_string();
    let keys: Vec<String> = words
        .flat_map(|w| w.split(','))
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    if keys
        .iter()
        .any(|k| !matches!(k.as_str(), "PK" | "FK" | "UK"))
    {
        return None;
    }
    Some(Attribute {
        kind,
        name,
        keys,
        comment: comment.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;

    fn diagram(source: &str) -> Diagram {
        parse(&prepare(source).expect("prepares")).expect("parses")
    }

    #[test]
    fn reads_relationships_in_symbols_and_words() {
        let d = diagram(
            "erDiagram\n  CUSTOMER ||--o{ ORDER : places\n  PERSON }o..o{ NAMED-DRIVER : is\n  CAR 1 to zero or more NAMED-DRIVER : allows\n  PERSON many(0) optionally to 0+ NAMED-DRIVER : \"may be\"\n",
        );
        let names: Vec<_> = d.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["CUSTOMER", "ORDER", "PERSON", "NAMED-DRIVER", "CAR"]
        );
        let r = &d.relationships;
        assert_eq!(
            (r[0].at_a, r[0].at_b, r[0].identifying),
            (Cardinality::OnlyOne, Cardinality::ZeroOrMore, true)
        );
        assert_eq!(
            (r[1].at_a, r[1].at_b, r[1].identifying),
            (Cardinality::ZeroOrMore, Cardinality::ZeroOrMore, false)
        );
        assert_eq!(
            (r[2].at_a, r[2].at_b, r[2].identifying),
            (Cardinality::OnlyOne, Cardinality::ZeroOrMore, true)
        );
        assert_eq!(
            (r[3].at_a, r[3].at_b, r[3].label.as_str()),
            (Cardinality::ZeroOrMore, Cardinality::ZeroOrMore, "may be")
        );
    }

    #[test]
    fn reads_attribute_tables_and_aliases() {
        let d = diagram(
            "erDiagram\n  p[Person] {\n    string(99) firstName PK, FK \"Only 99 characters\"\n    string[] parts\n  }\n  a[\"Customer Account\"] {\n  }\n",
        );
        assert_eq!(d.entities[0].alias, "Person");
        assert_eq!(
            d.entities[0].attributes[0],
            Attribute {
                kind: "string(99)".into(),
                name: "firstName".into(),
                keys: vec!["PK".into(), "FK".into()],
                comment: "Only 99 characters".into(),
            }
        );
        assert_eq!(d.entities[1].alias, "Customer Account");
    }
}
