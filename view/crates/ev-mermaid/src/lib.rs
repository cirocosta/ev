//! Mermaid diagrams, parsed and laid out natively into a plain scene of
//! boxes, paths, and lines of text that a window paints.
//!
//! Flowcharts and sequence diagrams are supported; other diagram types
//! and unsupported syntax return an [`Error`] that says what is wrong.
//! Text is measured through [`Measure`], so the layout fits the fonts the
//! window draws with. Input is bounded: see [`source`] for the limits.
//!
//! The graph layout, edge routing, and shapes are ported from Pele
//! (<https://pele.run>), and the parsing semantics follow edson, its Go
//! port; see NOTICE.

use std::fmt;

pub mod flowchart;
mod label;
pub mod layout;
pub mod route;
mod scene;
pub mod sequence;
pub mod shapes;
pub mod source;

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

/// Parses and lays out `source`, measuring text with `measure`.
pub fn render(source: &str, measure: &dyn Measure) -> Result<Scene, Error> {
    let lines = source::prepare(source)?;
    let keyword = lines[0].text.split_whitespace().next().unwrap_or("");
    match keyword {
        "flowchart" | "graph" => flowchart::render(&lines, measure),
        "sequenceDiagram" => sequence::render(&lines, measure),
        _ => Err(Error::Unsupported(
            keyword.trim_end_matches(':').to_string(),
        )),
    }
}

/// Layout works in f64, as Pele does; the scene is in f32.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn f32_of(v: f64) -> f32 {
    v as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_unsupported_diagrams() {
        let err = render("classDiagram\n  A <|-- B", &FixedWidth(0.6)).expect_err("unsupported");
        assert_eq!(
            err.to_string(),
            "classDiagram diagrams are not supported yet"
        );
    }
}
