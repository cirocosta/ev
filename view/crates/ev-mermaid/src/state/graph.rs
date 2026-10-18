//! A state diagram's statements resolved into the nodes and edges that
//! are drawn: `[*]` scoped to its document, regions split at `--`,
//! descriptions merged, and notes beside their states.
//!
//! Ported from `translate` in Pele's `src/diagrams/state/db.ts` and from
//! its `src/diagrams/state/graph.ts` (MIT, see NOTICE), which port
//! Mermaid's docTranslator and dataFetcher.

use std::collections::HashMap;

use super::parse::{Description, Diagram, Kind, Note, State, Stmt, direction};
use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Rect,
    /// A state with a title and lines of description.
    RectWithTitle,
    Start,
    End,
    Choice,
    Fork,
    Join,
    /// A region of a composite.
    Divider,
    /// A composite state.
    RoundedWithTitle,
    Note,
    /// The group Mermaid puts a note and its state in.
    NoteGroup,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub shape: Shape,
    pub label: String,
    pub description: Vec<String>,
    pub is_group: bool,
    pub parent: Option<String>,
    /// The direction inside a composite.
    pub dir: Option<String>,
    /// For a note: whether it sits left of its state, and which.
    pub left: bool,
    pub note_for: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub start: String,
    pub end: String,
    pub label: String,
    /// A note's dashed tie to its state.
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// Gives each `[*]` an id scoped to its document, and turns a document
/// split by `--` into one region per part.
pub fn translate(diagram: &mut Diagram) {
    let mut dividers = diagram.dividers;
    translate_doc("root", &mut diagram.doc, &mut dividers);
}

fn translate_state(parent: &str, state: &mut State, first: bool, dividers: &mut usize) {
    if state.id == "[*]" {
        state.id = format!("{parent}{}", if first { "_start" } else { "_end" });
        state.start = Some(first);
    }
    if let Some(doc) = state.doc.as_mut() {
        let id = state.id.clone();
        translate_doc(&id, doc, dividers);
    }
}

fn translate_doc(parent: &str, doc: &mut Vec<Stmt>, dividers: &mut usize) {
    split_regions(doc, dividers);
    for stmt in doc.iter_mut() {
        match stmt {
            Stmt::Relation(a, b, _) => {
                translate_state(parent, a, true, dividers);
                translate_state(parent, b, false, dividers);
            }
            Stmt::State(state) => translate_state(parent, state, true, dividers),
            Stmt::Dir(_) => {}
        }
    }
}

/// Each divider takes the statements before it as its region; the
/// statements after the last one make a region of their own.
fn split_regions(doc: &mut Vec<Stmt>, dividers: &mut usize) {
    let is_divider =
        |s: &Stmt| matches!(s, Stmt::State(st) if st.kind == Kind::Divider && st.doc.is_none());
    if !doc.iter().any(is_divider) {
        return;
    }
    let mut regions = Vec::new();
    let mut current = Vec::new();
    for stmt in std::mem::take(doc) {
        if is_divider(&stmt) {
            if let Stmt::State(mut divider) = stmt {
                divider.doc = Some(std::mem::take(&mut current));
                regions.push(Stmt::State(divider));
            }
        } else {
            current.push(stmt);
        }
    }
    if !current.is_empty() {
        *dividers += 1;
        let mut region = State {
            id: format!("divider-id-{dividers}"),
            kind: Kind::Divider,
            description: Description::None,
            doc: Some(current),
            note: None,
            start: None,
        };
        region.start = None;
        regions.push(Stmt::State(region));
    }
    *doc = regions;
}

/// A node's description while the graph is built: its id, a line, or a
/// title and lines.
#[derive(Debug, Clone)]
enum Text {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone)]
struct Draft {
    shape: Shape,
    text: Text,
    group: bool,
    dir: Option<String>,
}

#[derive(Default)]
struct Builder {
    graph: Graph,
    by_id: HashMap<String, usize>,
    drafts: HashMap<String, Draft>,
    counter: usize,
}

/// Resolves the documents into the nodes and edges that are drawn.
pub fn build(diagram: &Diagram) -> Result<Graph, Error> {
    let mut b = Builder::default();
    b.walk(None, &diagram.doc);
    if let Some(node) = b
        .graph
        .nodes
        .iter()
        .find(|n| n.is_group && !n.description.is_empty())
    {
        return Err(Error::syntax(
            1,
            &format!("composite state {} can only have a label", node.id),
        ));
    }
    Ok(b.graph)
}

impl Builder {
    fn walk(&mut self, parent: Option<&str>, doc: &[Stmt]) {
        for stmt in doc {
            match stmt {
                Stmt::State(state) => {
                    self.visit(parent, state);
                    if let Some(inner) = &state.doc {
                        self.walk(Some(&state.id), inner);
                    }
                }
                Stmt::Relation(a, b, label) => {
                    self.visit(parent, a);
                    self.visit(parent, b);
                    self.counter += 1;
                    self.graph.edges.push(Edge {
                        start: a.id.clone(),
                        end: b.id.clone(),
                        label: label.clone(),
                        dashed: false,
                    });
                }
                Stmt::Dir(_) => {}
            }
        }
    }

    fn insert(&mut self, node: Node) {
        if node.id.is_empty() {
            return;
        }
        if let Some(&i) = self.by_id.get(&node.id) {
            let existing = &mut self.graph.nodes[i];
            let parent = node.parent.clone().or_else(|| existing.parent.clone());
            existing.shape = node.shape;
            existing.label = node.label;
            existing.description = node.description;
            existing.is_group = node.is_group;
            existing.dir = node.dir;
            existing.parent = parent;
            if node.note_for.is_some() {
                existing.note_for = node.note_for;
                existing.left = node.left;
            }
        } else {
            self.by_id.insert(node.id.clone(), self.graph.nodes.len());
            self.graph.nodes.push(node);
        }
    }

    fn draft(&mut self, state: &State) -> &mut Draft {
        let id = state.id.clone();
        self.drafts.entry(id.clone()).or_insert_with(|| {
            let mut shape = match state.start {
                Some(true) => Shape::Start,
                Some(false) => Shape::End,
                None => Shape::Rect,
            };
            match state.kind {
                Kind::Default => {}
                Kind::Fork => shape = Shape::Fork,
                Kind::Join => shape = Shape::Join,
                Kind::Choice => shape = Shape::Choice,
                Kind::Divider => shape = Shape::Divider,
            }
            Draft {
                shape,
                text: Text::One(id),
                group: false,
                dir: None,
            }
        })
    }

    fn visit(&mut self, parent: Option<&str>, state: &State) {
        let id = state.id.clone();
        if id == "root" {
            return;
        }
        let draft = self.draft(state);
        let added: Vec<String> = match &state.description {
            Description::None => Vec::new(),
            Description::One(d) => vec![d.clone()],
            Description::Many(lines) => lines.clone(),
        };
        if !added.is_empty() {
            draft.text = match &draft.text {
                Text::Many(lines) => {
                    draft.shape = Shape::RectWithTitle;
                    lines
                        .iter()
                        .cloned()
                        .chain(added)
                        .collect::<Vec<_>>()
                        .into()
                }
                Text::One(s) if !s.is_empty() => {
                    draft.shape = Shape::RectWithTitle;
                    if *s == id {
                        added.into()
                    } else {
                        std::iter::once(s.clone())
                            .chain(added)
                            .collect::<Vec<_>>()
                            .into()
                    }
                }
                Text::One(_) => {
                    draft.shape = Shape::Rect;
                    match &state.description {
                        Description::Many(lines) => Text::Many(lines.clone()),
                        _ => Text::One(added[0].clone()),
                    }
                }
            };
        }
        if matches!(&draft.text, Text::Many(lines) if lines.len() == 1)
            && draft.shape == Shape::RectWithTitle
        {
            draft.shape = if draft.group {
                Shape::RoundedWithTitle
            } else {
                Shape::Rect
            };
        }
        if !draft.group
            && let Some(doc) = &state.doc
        {
            draft.group = true;
            draft.dir = Some(direction(doc).to_string());
            draft.shape = if state.kind == Kind::Divider {
                Shape::Divider
            } else {
                Shape::RoundedWithTitle
            };
        }
        let (label, description) = match &draft.text {
            Text::One(s) => (s.clone(), Vec::new()),
            Text::Many(lines) => (
                lines.first().cloned().unwrap_or_default(),
                lines.iter().skip(1).cloned().collect(),
            ),
        };
        let node = Node {
            id: id.clone(),
            shape: draft.shape,
            label: if draft.shape == Shape::Divider {
                String::new()
            } else {
                label
            },
            description,
            is_group: draft.group,
            parent: parent.filter(|p| *p != "root").map(str::to_string),
            dir: draft.dir.clone(),
            left: false,
            note_for: None,
        };
        match &state.note {
            Some(note) => self.aside(node, note),
            None => self.insert(node),
        }
    }

    /// Inserts a state with a note beside it, in the group of its own
    /// that Mermaid puts them in; the layout sets the note beside its
    /// state.
    fn aside(&mut self, node: Node, note: &Note) {
        let id = node.id.clone();
        let note_id = format!("{id}----note-{}", self.counter);
        self.counter += 1;
        let group_id = format!("{id}----parent");
        let aside = |aside_id: &str, shape: Shape, is_group: bool| Node {
            id: aside_id.to_string(),
            shape,
            label: note.text.clone(),
            description: Vec::new(),
            is_group,
            parent: None,
            dir: None,
            left: note.left,
            note_for: None,
        };
        let mut note_node = aside(&note_id, Shape::Note, false);
        note_node.parent = Some(group_id.clone());
        note_node.note_for = Some(id.clone());
        self.insert(aside(&group_id, Shape::NoteGroup, true));
        self.insert(note_node);
        self.insert(node);
        let (start, end) = if note.left {
            (note_id, id)
        } else {
            (id, note_id)
        };
        self.graph.edges.push(Edge {
            start,
            end,
            label: String::new(),
            dashed: true,
        });
    }
}

impl From<Vec<String>> for Text {
    fn from(lines: Vec<String>) -> Self {
        Text::Many(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::prepare;
    use crate::state::parse::parse;

    fn graph(source: &str) -> Graph {
        let mut d = parse(&prepare(source).expect("prepares")).expect("parses");
        translate(&mut d);
        build(&d).expect("builds")
    }

    #[test]
    fn scopes_start_and_end_to_their_documents() {
        let g = graph(
            "stateDiagram-v2\n  [*] --> A\n  state A {\n    [*] --> B\n    B --> [*]\n  }\n  A --> [*]\n",
        );
        let ids: Vec<_> = g
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n.shape, n.parent.as_deref()))
            .collect();
        assert_eq!(
            ids,
            [
                ("root_start", Shape::Start, None),
                ("A", Shape::RoundedWithTitle, None),
                ("A_start", Shape::Start, Some("A")),
                ("B", Shape::Rect, Some("A")),
                ("A_end", Shape::End, Some("A")),
                ("root_end", Shape::End, None),
            ]
        );
        assert_eq!(g.edges.len(), 4);
    }

    #[test]
    fn splits_regions_and_sets_notes_aside() {
        let g = graph(
            "stateDiagram-v2\n  state Active {\n    [*] --> On\n    --\n    [*] --> Idle\n  }\n  note left of Active : busy\n",
        );
        let regions: Vec<_> = g
            .nodes
            .iter()
            .filter(|n| n.shape == Shape::Divider)
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(regions, ["divider-id-1", "divider-id-2"]);
        let note = g
            .nodes
            .iter()
            .find(|n| n.shape == Shape::Note)
            .expect("a note");
        assert_eq!(note.note_for.as_deref(), Some("Active"));
        assert!(g.edges.iter().any(|e| e.dashed && e.end == "Active"));
    }
}
