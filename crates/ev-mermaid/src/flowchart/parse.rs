//! Flowchart syntax: nodes, shapes, chained and grouped edges, labels,
//! and subgraphs.
//!
//! Statement splitting, node and edge syntax, and the limits follow
//! edson's `flowchart.go` (MIT, see NOTICE). Beyond edson: subgraphs
//! (with titles, nesting, `direction`, and edges that end on them),
//! longer links, `<-->`, `--o`, `--x`, `~~~`, more shapes, and
//! `@{ shape: ... }`. Styling statements (`classDef`, `class`, `style`,
//! `linkStyle`, `click`, `:::class`) and the ids of edges are accepted and
//! ignored, since the diagram takes its colors from the theme.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::Error;
use crate::layout::compound::Dir;
use crate::route::Marker;
use crate::shapes::Shape;
use crate::source::{Line, MAX_EDGES, MAX_NESTING, MAX_NODES, skips_description, unquote};

const MAX_GROUPS: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub shape: Shape,
    pub group: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: String,
    pub title: String,
    pub parent: Option<usize>,
    pub dir: Option<Dir>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    Solid,
    Dotted,
    Thick,
    Invisible,
}

/// An end of an edge: a node, or a whole subgraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Node(usize),
    Group(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub from: End,
    pub to: End,
    pub label: String,
    pub stroke: Stroke,
    pub head: Marker,
    pub tail: Marker,
    /// How many ranks the edge spans at least.
    pub length: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    pub dir: Dir,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Copy)]
struct Link {
    stroke: Stroke,
    head: Marker,
    tail: Marker,
    length: i32,
}

pub fn parse(lines: &[Line]) -> Result<Graph, Error> {
    let statements = statements(lines)?;
    let Some((header, body)) = statements.split_first() else {
        return Err(Error::syntax(1, "expected a flowchart header"));
    };
    let dir = header_dir(header)?;
    let mut p = Parser::default();
    for s in body {
        p.statement(s)?;
    }
    if let Some(&open) = p.stack.last() {
        let line = statements.last().map_or(1, |s| s.num);
        return Err(Error::syntax(
            line,
            &format!("subgraph {} has no end", p.groups[open].id),
        ));
    }
    Ok(p.finish(dir))
}

fn header_dir(header: &Line) -> Result<Dir, Error> {
    let mut fields = header.text.split_whitespace();
    let kind = fields.next().unwrap_or("");
    if kind != "flowchart" && kind != "graph" {
        return Err(Error::syntax(header.num, "expected a flowchart header"));
    }
    match (fields.next(), fields.next()) {
        (None, _) => Ok(Dir::TopBottom),
        (Some(token), None) => Dir::named(token)
            .ok_or_else(|| Error::syntax(header.num, &format!("unknown direction {token}"))),
        _ => Err(Error::syntax(
            header.num,
            "expected one flowchart direction",
        )),
    }
}

/// Splits lines at semicolons outside quotes, labels, and shapes, and
/// drops blank lines, `%%` comments, and accessibility directives. A
/// quoted label that a line leaves open goes on in the next one, whatever
/// it holds.
fn statements(lines: &[Line]) -> Result<Vec<Line>, Error> {
    let mut out = Vec::new();
    let mut lines = lines.iter();
    let mut closes = true;
    while let Some(line) = lines.next() {
        if line.is_blank()
            || is_accessibility_line(&line.text)
            || skips_description(&line.text, &mut lines, |l| l.text.as_str(), &mut closes)
        {
            continue;
        }
        let mut text = Cow::Borrowed(line.text.as_str());
        let mut start = 0;
        let mut quoted = false;
        let mut pipe = false;
        let mut depth = 0i32;
        let mut end = None;
        let mut next = 0;
        loop {
            if next == text.len() {
                let Some(more) = quoted.then(|| lines.next()).flatten() else {
                    break;
                };
                let text = text.to_mut();
                text.push('\n');
                text.push_str(&more.text);
            }
            let bytes = text.as_bytes();
            let i = next;
            let c = bytes[i];
            next += 1;
            if c == b'"' {
                quoted = !quoted;
                continue;
            }
            if quoted {
                continue;
            }
            if c == b'|' && depth == 0 {
                pipe = !pipe;
                continue;
            }
            if pipe {
                continue;
            }
            match c {
                b'[' | b'(' | b'{' => depth += 1,
                // `>` opens the asymmetric shape right after a node id.
                b'>' if i > 0 && is_id_byte(bytes[i - 1]) => depth += 1,
                b']' | b')' | b'}' => depth -= 1,
                _ => {}
            }
            if usize::try_from(depth).is_ok_and(|d| d > MAX_NESTING) {
                return Err(Error::limit("shapes nest too deeply"));
            }
            if depth < 0 {
                return Err(Error::syntax(line.num, "unexpected closing bracket"));
            }
            if depth == 0 {
                if bytes[i..].starts_with(b"%%") {
                    end = Some(i);
                    break;
                }
                if c == b';' {
                    push_statement(&mut out, &text[start..i], line.num);
                    start = i + 1;
                }
            }
        }
        if quoted || pipe || depth != 0 {
            return Err(Error::syntax(line.num, "unterminated label or shape"));
        }
        let end = end.unwrap_or(text.len()).max(start);
        push_statement(&mut out, &text[start..end], line.num);
    }
    Ok(out)
}

fn is_accessibility_line(text: &str) -> bool {
    ["accTitle", "accDescr"].into_iter().any(|word| {
        text.strip_prefix(word)
            .map(str::trim_start)
            // a node with this name can still use `:::class`.
            .is_some_and(|rest| rest.starts_with(':') && !rest.starts_with(":::"))
    })
}

fn push_statement(out: &mut Vec<Line>, text: &str, num: usize) {
    let text = text.trim();
    if !text.is_empty() {
        out.push(Line {
            text: text.to_string(),
            num,
        });
    }
}

fn is_id_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn id_len(s: &str) -> usize {
    s.char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(s.len(), |(i, _)| i)
}

/// The index of `token` in `s` outside double quotes.
fn outside(s: &str, token: &str) -> Option<usize> {
    outside_match(s, |tail| tail.starts_with(token).then_some(())).map(|(i, ())| i)
}

fn outside_match<T>(s: &str, matches: impl Fn(&str) -> Option<T>) -> Option<(usize, T)> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && let Some(value) = matches(&s[i..]) {
            return Some((i, value));
        }
    }
    None
}

const SHAPES: &[(&str, &[(&str, Shape)])] = &[
    ("(((", &[(")))", Shape::DoubleCircle)]),
    ("((", &[("))", Shape::Circle)]),
    ("([", &[("])", Shape::Stadium)]),
    ("[[", &[("]]", Shape::Subroutine)]),
    ("[(", &[(")]", Shape::Cylinder)]),
    ("{{", &[("}}", Shape::Hexagon)]),
    (
        "[/",
        &[("/]", Shape::LeanRight), ("\\]", Shape::TrapBottom)],
    ),
    ("[\\", &[("\\]", Shape::LeanLeft), ("/]", Shape::TrapTop)]),
    ("[", &[("]", Shape::Rect)]),
    ("(", &[(")", Shape::Rounded)]),
    ("{", &[("}", Shape::Diamond)]),
];

/// Try longer openings first. For shapes with the same opening, the
/// first unquoted closing delimiter decides the shape.
fn shape_label(rest: &str) -> Option<(&str, usize, Shape)> {
    SHAPES.iter().find_map(|&(open, closings)| {
        let inner = rest.strip_prefix(open)?;
        let (end, (close, shape)) = outside_match(inner, |tail| {
            closings
                .iter()
                .copied()
                .find(|&(close, _)| tail.starts_with(close))
        })?;
        Some((&inner[..end], open.len() + end + close.len(), shape))
    })
}

#[derive(Default)]
struct Parser {
    nodes: Vec<Node>,
    ids: HashMap<String, usize>,
    edges: Vec<(usize, usize, Edge)>,
    groups: Vec<Group>,
    group_ids: HashMap<String, usize>,
    stack: Vec<usize>,
    edge_ids: HashSet<String>,
}

impl Parser {
    fn statement(&mut self, s: &Line) -> Result<(), Error> {
        // `e1@{ animate: true }` styles an edge named before it.
        if let Some((id, _)) = s.text.split_once("@{")
            && self.edge_ids.contains(id.trim_end())
        {
            return Ok(());
        }
        let first = s.text.split_whitespace().next().unwrap_or("");
        match first {
            "subgraph" => self.open_group(s),
            "end" if s.text == "end" => self.close_group(s),
            "direction" => {
                let dir = s.text.split_whitespace().nth(1).and_then(Dir::named);
                if let (Some(&g), Some(dir)) = (self.stack.last(), dir) {
                    self.groups[g].dir = Some(dir);
                }
                Ok(())
            }
            "classDef" | "class" | "style" | "linkStyle" | "click" | "accTitle" | "accDescr"
            | "accTitle:" | "accDescr:" => Ok(()),
            _ => self.chain(s),
        }
    }

    fn open_group(&mut self, s: &Line) -> Result<(), Error> {
        if self.groups.len() >= MAX_GROUPS {
            return Err(Error::limit("too many subgraphs"));
        }
        if self.stack.len() >= MAX_NESTING {
            return Err(Error::limit("subgraphs nest too deeply"));
        }
        let rest = s.text["subgraph".len()..].trim();
        let (id, title) = if rest.starts_with('"') {
            let title = unquote(rest).to_string();
            (title.clone(), title)
        } else {
            let n = id_len(rest);
            let after = rest[n..].trim();
            if n > 0 && after.starts_with('[') && after.ends_with(']') {
                (
                    rest[..n].to_string(),
                    unquote(&after[1..after.len() - 1]).to_string(),
                )
            } else {
                (rest.to_string(), rest.to_string())
            }
        };
        if id.is_empty() {
            return Err(Error::syntax(s.num, "a subgraph needs a name"));
        }
        let index = self.groups.len();
        self.groups.push(Group {
            id: id.clone(),
            title,
            parent: self.stack.last().copied(),
            dir: None,
        });
        self.group_ids.insert(id, index);
        self.stack.push(index);
        Ok(())
    }

    fn close_group(&mut self, s: &Line) -> Result<(), Error> {
        if self.stack.pop().is_none() {
            return Err(Error::syntax(s.num, "end without a subgraph"));
        }
        Ok(())
    }

    fn chain(&mut self, s: &Line) -> Result<(), Error> {
        let (mut from, mut rest) = self.group_of_nodes(&s.text, s.num)?;
        while !rest.is_empty() {
            let (link, label, after) = parse_link(self.edge_id(rest), s.num)?;
            let (to, after) = self.group_of_nodes(after, s.num)?;
            if self.edges.len() + from.len() * to.len() > MAX_EDGES {
                return Err(Error::limit("too many edges"));
            }
            for &a in &from {
                for &b in &to {
                    self.edges.push((
                        a,
                        b,
                        Edge {
                            from: End::Node(a),
                            to: End::Node(b),
                            label: label.clone(),
                            stroke: link.stroke,
                            head: link.head,
                            tail: link.tail,
                            length: link.length,
                        },
                    ));
                }
            }
            from = to;
            rest = after;
        }
        Ok(())
    }

    /// The link at the start of `s` without the id in `e1@-->`.
    fn edge_id<'a>(&mut self, s: &'a str) -> &'a str {
        let Some((id, link)) = s.split_once('@') else {
            return s;
        };
        // text on a link may hold an `@` too, but that link comes first.
        if id.contains(|c: char| c.is_whitespace() || c == '"')
            || link_token(s).is_some()
            || link_token(link).is_none()
        {
            return s;
        }
        self.edge_ids.insert(id.to_owned());
        link
    }

    /// Nodes joined by `&`, and what follows them.
    fn group_of_nodes<'a>(
        &mut self,
        mut s: &'a str,
        num: usize,
    ) -> Result<(Vec<usize>, &'a str), Error> {
        let mut nodes = Vec::new();
        loop {
            let (node, rest) = self.node(s, num)?;
            nodes.push(node);
            match rest.strip_prefix('&') {
                Some(more) => s = more,
                None => return Ok((nodes, rest)),
            }
        }
    }

    fn node<'a>(&mut self, input: &'a str, num: usize) -> Result<(usize, &'a str), Error> {
        let input = input.trim_start();
        let n = id_len(input);
        if n == 0 {
            return Err(Error::syntax(num, "expected a node name"));
        }
        let id = &input[..n];
        let mut rest = input[n..].trim_start();
        let mut shaped = None;
        if let Some(meta) = rest.strip_prefix("@{") {
            let end = outside(meta, "}").ok_or_else(|| Error::syntax(num, "unterminated @{ }"))?;
            shaped = Some(shape_meta(&meta[..end], id, num)?);
            rest = meta[end + 1..].trim_start();
        } else {
            if let Some((label, used, shape)) = shape_label(rest) {
                shaped = Some((unquote(label).to_string(), shape));
                rest = rest[used..].trim_start();
            }
            if shaped.is_none() && rest.starts_with('>') {
                let end =
                    outside(rest, "]").ok_or_else(|| Error::syntax(num, "unterminated shape"))?;
                shaped = Some((unquote(&rest[1..end]).to_string(), Shape::Odd));
                rest = rest[end + 1..].trim_start();
            }
            if shaped.is_none() && rest.starts_with(['[', '(', '{']) {
                return Err(Error::syntax(num, "unterminated or unknown node shape"));
            }
        }
        if let Some(classes) = rest.strip_prefix(":::") {
            let n = classes
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(classes.len());
            rest = classes[n..].trim_start();
        }
        let index = self.store(id, shaped)?;
        Ok((index, rest))
    }

    fn store(&mut self, id: &str, shaped: Option<(String, Shape)>) -> Result<usize, Error> {
        let index = if let Some(&i) = self.ids.get(id) {
            i
        } else {
            if self.nodes.len() >= MAX_NODES {
                return Err(Error::limit("too many nodes"));
            }
            self.ids.insert(id.to_string(), self.nodes.len());
            self.nodes.push(Node {
                id: id.to_string(),
                label: id.to_string(),
                shape: Shape::Rect,
                group: None,
            });
            self.nodes.len() - 1
        };
        if let Some((label, shape)) = shaped {
            self.nodes[index].label = label;
            self.nodes[index].shape = shape;
        }
        // a node belongs to the innermost subgraph it is first mentioned in.
        if self.nodes[index].group.is_none() {
            self.nodes[index].group = self.stack.last().copied();
        }
        Ok(index)
    }

    /// Turns nodes named like subgraphs into those subgraphs, and drops
    /// subgraphs with nothing in them.
    fn finish(mut self, dir: Dir) -> Graph {
        let mut alias: HashMap<usize, usize> = HashMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(&g) = self.group_ids.get(&node.id) {
                alias.insert(i, g);
                // a subgraph mentioned inside another nests in it.
                if self.groups[g].parent.is_none()
                    && let Some(outer) = node.group
                    && !self.contains(g, outer)
                {
                    self.groups[g].parent = Some(outer);
                }
            }
        }
        let mut renumber = vec![usize::MAX; self.nodes.len()];
        let mut nodes = Vec::new();
        for (i, node) in self.nodes.into_iter().enumerate() {
            if !alias.contains_key(&i) {
                renumber[i] = nodes.len();
                nodes.push(node);
            }
        }
        let end = |i: usize| match alias.get(&i) {
            Some(&g) => End::Group(g),
            None => End::Node(renumber[i]),
        };
        let edges = self
            .edges
            .into_iter()
            .map(|(a, b, mut edge)| {
                edge.from = end(a);
                edge.to = end(b);
                edge
            })
            .collect();
        Graph {
            dir,
            nodes,
            edges,
            groups: self.groups,
        }
    }

    /// Whether group `outer` is `inner` or holds it.
    fn contains(&self, outer: usize, inner: usize) -> bool {
        let mut at = Some(inner);
        let mut hops = 0;
        while let Some(g) = at {
            if g == outer {
                return true;
            }
            at = self.groups[g].parent;
            hops += 1;
            if hops > MAX_GROUPS {
                return true;
            }
        }
        false
    }
}

/// `@{ shape: cyl, label: "Text" }`.
fn shape_meta(meta: &str, id: &str, num: usize) -> Result<(String, Shape), Error> {
    let mut label = id.to_string();
    let mut shape = Shape::Rect;
    let mut rest = meta;
    while !rest.is_empty() {
        let end = outside(rest, ",").unwrap_or(rest.len());
        let pair = &rest[..end];
        rest = rest.get(end + 1..).unwrap_or("");
        let Some((key, value)) = pair.split_once(':') else {
            continue;
        };
        let value = unquote(value);
        match key.trim() {
            "shape" => {
                shape = Shape::named(value)
                    .ok_or_else(|| Error::syntax(num, &format!("unsupported shape {value}")))?;
            }
            "label" => label = value.to_string(),
            _ => {}
        }
    }
    Ok((label, shape))
}

/// A link and its label, and what follows it.
fn parse_link(s: &str, num: usize) -> Result<(Link, String, &str), Error> {
    let s = s.trim_start();
    let bad = || Error::syntax(num, "unsupported or malformed edge");
    let (mut link, rest) = link_token(s).ok_or_else(bad)?;
    // `-- text -->`: the opening has no head and is followed by text.
    let opening = &s[..s.len() - rest.len()];
    if link.head == Marker::None
        && matches!(
            opening.trim_start_matches(['<', 'x', 'o']),
            "--" | "==" | "-."
        )
    {
        let close = match link.stroke {
            Stroke::Dotted => ".-",
            Stroke::Thick => "==",
            _ => "--",
        };
        let at = outside(rest, close).ok_or_else(bad)?;
        let label = unquote(&rest[..at]).to_owned();
        let (end, after) = link_token(&rest[at..]).ok_or_else(bad)?;
        link.head = end.head;
        link.length = end.length;
        return Ok((link, label, after.trim_start()));
    }
    let rest = rest.trim_start();
    if let Some(piped) = rest.strip_prefix('|') {
        let end =
            outside(piped, "|").ok_or_else(|| Error::syntax(num, "unterminated edge label"))?;
        let label = unquote(&piped[..end]).to_owned();
        return Ok((link, label, piped[end + 1..].trim_start()));
    }
    Ok((link, String::new(), rest))
}

/// A link's token at the start of `s`: an optional tail marker, a body of
/// dashes, dots, or equals signs, and an optional head marker.
fn link_token(s: &str) -> Option<(Link, &str)> {
    let b = s.as_bytes();
    if s.starts_with("~~~") {
        let n = s.bytes().take_while(|&c| c == b'~').count();
        return Some((
            Link {
                stroke: Stroke::Invisible,
                head: Marker::None,
                tail: Marker::None,
                length: 1,
            },
            &s[n..],
        ));
    }
    let body_byte = |c: Option<&u8>| matches!(c, Some(b'-' | b'.' | b'='));
    let (tail, start) = match b.first() {
        Some(b'<') => (Marker::Arrow, 1),
        Some(b'x') if body_byte(b.get(1)) && body_byte(b.get(2)) => (Marker::Cross, 1),
        Some(b'o') if body_byte(b.get(1)) && body_byte(b.get(2)) => (Marker::Circle, 1),
        _ => (Marker::None, 0),
    };
    let mut i = start;
    while body_byte(b.get(i)) {
        i += 1;
    }
    let body = &s[start..i];
    if body.len() < 2 || body.starts_with('.') && !s[..i].starts_with('.') && start == i {
        return None;
    }
    let stroke = if body.contains('=') {
        Stroke::Thick
    } else if body.contains('.') {
        Stroke::Dotted
    } else {
        Stroke::Solid
    };
    let head = match b.get(i) {
        Some(b'>') => Marker::Arrow,
        Some(b'x') => Marker::Cross,
        Some(b'o') => Marker::Circle,
        _ => Marker::None,
    };
    if head != Marker::None {
        i += 1;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // bodies are short
    let length = match stroke {
        Stroke::Dotted => body.matches('.').count() as i32,
        _ => body.len() as i32 - if head == Marker::None { 2 } else { 1 },
    };
    Some((
        Link {
            stroke,
            head,
            tail,
            length: length.clamp(1, 8),
        },
        &s[i..],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;

    fn graph(source: &str) -> Graph {
        parse(&prepare(source).expect("prepares")).expect("parses")
    }

    fn error(source: &str) -> String {
        parse(&prepare(source).expect("prepares"))
            .expect_err("fails")
            .to_string()
    }

    #[test]
    fn a_non_ascii_node_id_parses() {
        let g = graph("flowchart TD\né --> B %% note");
        let ids: Vec<_> = g.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["é", "B"]);
        assert_eq!(g.edges.len(), 1);
        assert!(crate::parse("swimlane-beta TD\né --> B").is_ok());
    }

    #[test]
    fn parses_shapes_labels_and_chains() {
        let g = graph(
            "flowchart LR\n  A[Start] --> B{Ok?} -->|yes| C([Done])\n  B -- no --> D[(DB)]; D --> E((x))\n",
        );
        assert_eq!(g.dir, Dir::LeftRight);
        let shapes: Vec<_> = g
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n.label.as_str(), n.shape))
            .collect();
        assert_eq!(
            shapes,
            [
                ("A", "Start", Shape::Rect),
                ("B", "Ok?", Shape::Diamond),
                ("C", "Done", Shape::Stadium),
                ("D", "DB", Shape::Cylinder),
                ("E", "x", Shape::Circle)
            ]
        );
        let labels: Vec<_> = g.edges.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["", "yes", "no", ""]);
    }

    #[test]
    fn a_slanted_shape_stops_at_its_first_unquoted_closing() {
        for (chain, label, first, second) in [
            (
                r#"A[/"a/]"\] --> B[/b/]"#,
                "a/]",
                Shape::TrapBottom,
                Shape::LeanRight,
            ),
            (r"A[\a/] --> B[\b\]", "a", Shape::TrapTop, Shape::LeanLeft),
        ] {
            let g = graph(&format!("flowchart TD\n{chain}"));
            let nodes: Vec<_> = g
                .nodes
                .iter()
                .map(|n| (n.id.as_str(), n.label.as_str(), n.shape))
                .collect();
            assert_eq!(nodes, [("A", label, first), ("B", "b", second)], "{chain}");
            assert_eq!(g.edges.len(), 1, "{chain}");
        }
    }

    #[test]
    #[allow(clippy::items_after_statements)] // the markers read best unqualified
    fn parses_link_kinds() {
        let g = graph(
            "graph TD\nA --> B\nA --- C\nA -.-> D\nA ==> E\nA <--> F\nA --o G\nA --x H\nA ---> I\nA -. t .-> J\nA ~~~ K\nA == t ==> L\n",
        );
        let kinds: Vec<_> = g
            .edges
            .iter()
            .map(|e| (e.stroke, e.tail, e.head, e.length))
            .collect();
        use Marker::{Arrow, Circle, Cross, None};
        assert_eq!(
            kinds,
            [
                (Stroke::Solid, None, Arrow, 1),
                (Stroke::Solid, None, None, 1),
                (Stroke::Dotted, None, Arrow, 1),
                (Stroke::Thick, None, Arrow, 1),
                (Stroke::Solid, Arrow, Arrow, 1),
                (Stroke::Solid, None, Circle, 1),
                (Stroke::Solid, None, Cross, 1),
                (Stroke::Solid, None, Arrow, 2),
                (Stroke::Dotted, None, Arrow, 1),
                (Stroke::Invisible, None, None, 1),
                (Stroke::Thick, None, Arrow, 1),
            ]
        );
        assert_eq!(g.edges[8].label, "t");
    }

    #[test]
    fn groups_nodes_into_subgraphs() {
        let g = graph(
            "flowchart LR\n  outside --> sub1\n  subgraph sub1 [First one]\n    a --> b\n    subgraph inner\n      c\n    end\n  end\n  b --> c\n",
        );
        assert_eq!(g.groups.len(), 2);
        assert_eq!(g.groups[0].title, "First one");
        assert_eq!(g.groups[1].parent, Some(0));
        let ids: Vec<_> = g.nodes.iter().map(|n| (n.id.as_str(), n.group)).collect();
        assert_eq!(
            ids,
            [
                ("outside", None),
                ("a", Some(0)),
                ("b", Some(0)),
                ("c", Some(1))
            ]
        );
        assert_eq!(g.edges[0].to, End::Group(0));
    }

    #[test]
    fn ignores_styling() {
        let g = graph(
            "flowchart TD\n  A:::hot --> B\n  classDef hot fill:#f00\n  class A hot\n  style B stroke:#000\n  linkStyle 0 stroke:red\n  click A callback\n",
        );
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
    }

    #[test]
    fn a_label_property_may_hold_commas_and_colons() {
        let g = graph(
            "flowchart TD\n  A@{ shape: cyl, label: \"Users, orders: all\" } --> B@{label: \"a, b\"}\n",
        );
        assert_eq!(g.nodes[0].label, "Users, orders: all");
        assert_eq!(g.nodes[0].shape, Shape::Cylinder);
        assert_eq!(g.nodes[1].label, "a, b");
    }

    #[test]
    fn a_quoted_label_goes_on_over_lines() {
        let g = graph(
            "flowchart TD\n  A[\"one\n  two; %% three\"] -- \"x\n  y\" --> B(\"`**bold**\n  text`\")\n  subgraph \"in\n  side\"\n  C\n  end\n  C --> A\n",
        );
        assert_eq!(g.nodes[0].label, "one\ntwo; %% three");
        assert_eq!(g.nodes[1].label, "`**bold**\ntext`");
        assert_eq!(g.edges[0].label, "x\ny");
        assert_eq!(g.groups[0].title, "in\nside");
        assert_eq!(g.edges.len(), 2);
        // a quote that never closes is reported where it opens, and one
        // in a comment opens nothing.
        assert_eq!(
            error("flowchart TD\nA --> B\nB[\"open]\nC --> D"),
            "line 3: unterminated label or shape"
        );
        assert_eq!(
            graph("flowchart TD\nA --> B %% 5\"\nC --> D").edges.len(),
            2
        );
    }

    #[test]
    fn a_quoted_label_keeps_blank_and_percent_lines() {
        let source = "TD\n  %% before\n\n  A[\"one\n\n  %% two\n  three\"] --> B[\"four\n  %% five\"] %% after\n\n  %% C --> D\n  B --> A\n";
        for kind in ["flowchart", "graph", "swimlane-beta", "swimlane"] {
            let lines = prepare(&format!("{kind} {source}")).expect("prepares");
            let g = match kind {
                "swimlane-beta" | "swimlane" => crate::swimlane::parse(&lines),
                _ => parse(&lines),
            }
            .expect("parses");
            assert_eq!(g.nodes.len(), 2, "{kind}");
            assert_eq!(g.nodes[0].label, "one\n\n%% two\nthree", "{kind}");
            assert_eq!(g.nodes[1].label, "four\n%% five", "{kind}");
            assert_eq!(g.edges.len(), 2, "{kind}");
        }
        // lines keep their numbers, and what follows the last statement
        // moves no report.
        assert_eq!(
            error("flowchart TD\nA[\"one\n\n%% two\"]\n\nB[open\n%% end\n"),
            "line 6: unterminated label or shape"
        );
        assert_eq!(
            error("flowchart TD\nsubgraph s\nA --> B\n\n%% end\n"),
            "line 3: subgraph s has no end"
        );
    }

    /// What reads as a description outside a label is text inside one.
    #[test]
    fn a_quoted_label_keeps_a_line_like_a_description() {
        for literal in [
            "accDescr {literal}",
            "accDescr: { literal }",
            "accDescr {\nliteral\n}",
            "accDescr {literal",
            "accTitle:Orders today; next",
            "accDescr: step 1) start; two",
        ] {
            for kind in ["flowchart", "graph", "swimlane-beta", "swimlane"] {
                let source = format!(
                    "{kind} TD\n  A[\"one\n{literal}\nthree\"] --> B[\"{literal}\"]\n  B --> A\n"
                );
                let lines = prepare(&source).expect("prepares");
                let g = match kind {
                    "swimlane-beta" | "swimlane" => crate::swimlane::parse(&lines),
                    _ => parse(&lines),
                }
                .unwrap_or_else(|e| panic!("{source}: {e}"));
                assert_eq!(g.nodes[0].label, format!("one\n{literal}\nthree"), "{kind}");
                assert_eq!(g.nodes[1].label, literal, "{kind}");
                assert_eq!(g.edges.len(), 2, "{kind}");
            }
        }
        // the label may close on that line.
        let g = graph("flowchart TD\n  A[\"one\n  accDescr {literal}\"] --> B\n");
        assert_eq!(g.nodes[0].label, "one\naccDescr {literal}");
        assert_eq!(g.edges.len(), 1);
    }

    #[test]
    fn a_description_outside_a_label_is_skipped() {
        for block in [
            "accDescr {literal}",
            "accDescr: { literal }",
            "accDescr {\n  C --> D\n\n  %% a \"quote\n  }",
            "accDescr{ say \"hi\n C --> D }",
        ] {
            let g = graph(&format!(
                "flowchart TD\n  {block}\n  A[\"one\n  two\"] --> B\n  {block}\n  B --> A\n"
            ));
            let ids: Vec<_> = g.nodes.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ids, ["A", "B"], "{block}");
            assert_eq!(g.nodes[0].label, "one\ntwo", "{block}");
            assert_eq!(g.edges.len(), 2, "{block}");
        }
        // nor does it move a report.
        assert_eq!(
            error("flowchart TD\nsubgraph s\nA --> B\naccDescr {\nliteral\n}\n"),
            "line 3: subgraph s has no end"
        );
        // one that never closes hides nothing.
        assert_eq!(
            error("flowchart TD\naccDescr {\nA --> B\n"),
            "line 2: unterminated label or shape"
        );
    }

    #[test]
    fn single_line_accessibility_text_is_not_diagram_syntax() {
        for directive in [
            "accTitle:Orders",
            "accTitle : Orders \"today [",
            "accDescr: one; two",
            "accDescr: step 1) start",
        ] {
            let g = graph(&format!(
                "flowchart TD\n{directive}\naccTitle:::hot --> accDescr:::hot\n"
            ));
            let ids: Vec<_> = g.nodes.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ids, ["accTitle", "accDescr"], "{directive}");
            assert_eq!(g.edges.len(), 1, "{directive}");
        }
    }

    /// An edge's id serves only its animation and styling.
    #[test]
    fn edge_ids_are_ignored() {
        let g = graph(
            "flowchart LR\n  A e1@--> B e-2@==>|yes| C\n  C[x] o3@-- no --> D\n  A -->|a@--b| D\n  e1@{ animate: true }\n  e-2@{ curve: linear, step: 1 }\n  class e1 fast\n",
        );
        let ids: Vec<_> = g.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["A", "B", "C", "D"]);
        let labels: Vec<_> = g.edges.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["", "yes", "no", "a@--b"]);
        // the same form still gives a node its shape.
        assert_eq!(graph("flowchart LR\n  e1@{ shape: cyl }").nodes.len(), 1);
    }

    #[test]
    fn reports_what_is_wrong() {
        assert_eq!(error("flowchart XY\nA-->B"), "line 1: unknown direction XY");
        assert_eq!(
            error("flowchart TD\nA -> B"),
            "line 2: unsupported or malformed edge"
        );
        assert_eq!(
            error("flowchart TD\nA[open"),
            "line 2: unterminated label or shape"
        );
        assert_eq!(
            error("flowchart TD\nsubgraph S\nA"),
            "line 3: subgraph S has no end"
        );
        assert_eq!(error("flowchart TD\nend"), "line 2: end without a subgraph");
    }
}
