//! Mermaid diagrams, parsed and laid out natively into a plain scene of
//! boxes, paths, and lines of text that a window paints.
//!
//! Flowcharts, sequence, state, ER, class, event modeling, Gantt, and
//! swimlane diagrams are supported;
//! other diagram types and unsupported syntax return an [`Error`] that
//! says what is wrong.
//! Text is measured through [`Measure`], so the layout fits the fonts the
//! window draws with. Input is bounded: see [`source`] for the limits.
//!
//! The graph layout, edge routing, and shapes are ported from Pele
//! (<https://pele.run>), and the parsing semantics follow edson, its Go
//! port; see NOTICE.

use std::fmt;

pub mod class;
mod draw;
pub mod er;
pub mod eventmodeling;
mod flowchart;
pub mod gantt;
mod label;
pub mod layout;
mod route;
mod scene;
mod svg;
pub use svg::svg;
mod sequence;
mod shapes;
pub mod source;
pub mod state;
mod swimlane;

pub use scene::{
    Anchor, FixedWidth, Font, Item, Measure, Paint, Point, Role, Scene, Seg, Stroke, Weight,
};

/// Why a diagram could not be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A diagram type this crate does not draw, by its keyword.
    Unsupported(String),
    /// Invalid or unsupported syntax, at a one-based line.
    Syntax { line: usize, message: String },
    /// The diagram is larger than the limits allow.
    Limit(String),
}

impl Error {
    pub(crate) fn syntax(line: usize, message: &str) -> Self {
        Self::Syntax {
            line,
            message: message.to_string(),
        }
    }

    pub(crate) fn limit(message: impl Into<String>) -> Self {
        Self::Limit(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(kind) => write!(f, "{kind} diagrams are not supported yet"),
            Error::Syntax { line, message } => write!(f, "line {line}: {message}"),
            Error::Limit(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

/// A parsed diagram, ready to lay out.
#[derive(Debug, Clone, PartialEq)]
pub enum Diagram {
    Flowchart(flowchart::Graph),
    Sequence(sequence::Diagram),
    State(state::Diagram),
    Er(er::Diagram),
    Class(class::Diagram),
    EventModeling(eventmodeling::Diagram),
    Gantt(gantt::Diagram),
    Swimlane(swimlane::Diagram),
}

/// Parses `source`. This is cheap next to laying it out, so a caller can
/// learn whether a diagram draws before it has the fonts to lay it out.
pub fn parse(source: &str) -> Result<Diagram, Error> {
    let lines = source::prepare(source)?;
    let keyword = lines[0].text.split_whitespace().next().unwrap_or("");
    match keyword {
        "flowchart" | "graph" => flowchart::parse(&lines).map(Diagram::Flowchart),
        "sequenceDiagram" => sequence::parse(&lines).map(Diagram::Sequence),
        "stateDiagram" | "stateDiagram-v2" => state::parse(&lines).map(Diagram::State),
        "erDiagram" => er::parse(&lines).map(Diagram::Er),
        "eventmodeling" => parse_eventmodeling(source, lines[0].num).map(Diagram::EventModeling),
        "gantt" => gantt::parse(&lines).map(Diagram::Gantt),
        "swimlane" | "swimlane-beta" => swimlane::parse(&lines).map(Diagram::Swimlane),
        "classDiagram" | "classDiagram-v2" => {
            let config = class::Config {
                hierarchical: source::setting(source, "hierarchicalNamespaces").unwrap_or(true),
                hide_empty: source::setting(source, "hideEmptyMembersBox").unwrap_or(false),
            };
            class::parse(&lines, config).map(Diagram::Class)
        }
        _ => Err(Error::Unsupported(
            keyword.trim_end_matches(':').to_string(),
        )),
    }
}

// data blocks are literal content, so the event-modeling lexer must see
// indentation, blank lines and comment-looking text inside them.
fn parse_eventmodeling(source: &str, header: usize) -> Result<eventmodeling::Diagram, Error> {
    let lines = source
        .strip_prefix('\u{feff}')
        .unwrap_or(source)
        .lines()
        .enumerate()
        .skip(header - 1)
        .map(|(i, text)| source::Line {
            text: text.to_string(),
            num: i + 1,
        })
        .collect::<Vec<_>>();
    eventmodeling::parse(&lines)
}

impl Diagram {
    /// Lays the diagram out, measuring text with `measure`.
    pub fn layout(&self, measure: &dyn Measure) -> Scene {
        match self {
            Diagram::Flowchart(graph) => flowchart::draw(graph, measure),
            Diagram::Sequence(diagram) => sequence::draw(diagram, measure),
            Diagram::State(diagram) => state::draw(diagram, measure),
            Diagram::Er(diagram) => er::draw(diagram, measure),
            Diagram::Class(diagram) => class::draw(diagram, measure),
            Diagram::EventModeling(diagram) => eventmodeling::draw(diagram, measure),
            Diagram::Gantt(diagram) => gantt::draw(diagram, measure),
            Diagram::Swimlane(diagram) => swimlane::draw(diagram, measure),
        }
    }
}

/// Parses and lays out `source`, measuring text with `measure`.
pub fn render(source: &str, measure: &dyn Measure) -> Result<Scene, Error> {
    Ok(parse(source)?.layout(measure))
}

/// Layout works in f64, as Pele does; the scene is in f32.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn f32_of(v: f64) -> f32 {
    v as f32
}

/// JavaScript's `Math.round`, as Pele rounds: halves round up.
pub(crate) fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_literal_event_modeling_data() {
        let source = "---\ntitle: Example\n---\neventmodeling\ntf 01 evt Updated [[D]]\ndata D {\n  %% literal\n  outer:\n    nested: true\n\n  tail: value\n}\n";
        let Diagram::EventModeling(diagram) = parse(source).expect("parses") else {
            panic!("expected event modeling");
        };
        assert_eq!(
            diagram.frames[0].data.as_deref(),
            Some("%% literal\nouter:\n  nested: true\n\ntail: value")
        );
    }

    #[test]
    fn accessibility_directives_do_not_change_statement_diagrams() {
        for (header, statement) in [
            ("sequenceDiagram", "Alice->>Bob: Done"),
            ("stateDiagram", "A --> B"),
            ("stateDiagram-v2", "A --> B"),
            ("erDiagram", "A ||--o{ B : owns"),
        ] {
            let plain = parse(&format!("{header}\n{statement}\n")).unwrap();
            for directive in [
                "accTitle: Orders",
                "accTitle:Orders",
                "accTitle :Orders",
                "accDescr: Two; words",
                "accDescr:Two; words",
                "accDescr :Two; words",
            ] {
                let source = format!("{header}\n{directive}\n{statement}\n");
                assert_eq!(
                    parse(&source).unwrap_or_else(|e| panic!("{source}: {e}")),
                    plain,
                    "{source}"
                );
            }
        }
    }

    #[test]
    fn accessibility_directives_after_a_flowchart_statement() {
        let plain = parse("flowchart TD\nA --> B\n").unwrap();
        for directive in [
            "accTitle: Orders",
            "accTitle:Orders",
            "accDescr: More",
            "accDescr:More",
        ] {
            let source = format!("flowchart TD\nA --> B; {directive}\n");
            assert_eq!(parse(&source).unwrap(), plain, "{source}");
        }
    }

    #[test]
    fn accessibility_words_in_real_statements_are_preserved() {
        for (header, statement, named) in [
            (
                "sequenceDiagram",
                "Alice->>Bob: Done",
                "accTitle->>Bob: Done",
            ),
            ("stateDiagram-v2", "A --> B", "accTitle --> B"),
            ("flowchart TD", "A --> B", "accTitle --> B"),
            ("swimlane TD", "A --> B", "accDescr --> B"),
            ("erDiagram", "A ||--o{ B : owns", "accTitle ||--o{ B : owns"),
        ] {
            let plain = parse(&format!("{header}\n{statement}\n")).unwrap();
            let with_name = parse(&format!("{header}\n{statement}\n{named}\n")).unwrap();
            assert_ne!(with_name, plain);
        }
        let diagram =
            parse("stateDiagram-v2\nA --> B\nnote right of A\naccTitle:literal\nend note\n")
                .unwrap();
        assert!(format!("{diagram:?}").contains("accTitle:literal"));
    }

    #[test]
    fn names_unsupported_diagrams() {
        let err = render("pie\n  title A", &FixedWidth(0.6)).expect_err("unsupported");
        assert_eq!(err.to_string(), "pie diagrams are not supported yet");
    }
}
