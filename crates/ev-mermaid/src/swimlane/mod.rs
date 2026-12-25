//! Swimlanes use flowchart syntax, shapes and edge drawing, with shared ranks.
//!
//! Based on Pele's swimlane variant and `src/layout/lanes.ts` (MIT; see
//! NOTICE). Lane titles deliberately remain horizontal: Scene has no rotation.

mod layout;

use crate::flowchart::{self, Graph};
use crate::source::Line;
use crate::{Error, Measure, Scene};

pub type Diagram = Graph;

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let mut lines = lines.to_vec();
    let Some(header) = lines.first_mut() else {
        return Err(Error::syntax(1, "expected a swimlane header"));
    };
    // Mermaid 13 dropped the suffix; both headers mean the same.
    let Some(rest) = header.text.strip_prefix("swimlane") else {
        return Err(Error::syntax(header.num, "expected a swimlane header"));
    };
    let rest = rest.strip_prefix("-beta").unwrap_or(rest);
    header.text = format!("flowchart{rest}");
    let mut graph = flowchart::parse(&lines)?;
    for group in &mut graph.groups {
        group.dir = None;
    }
    if graph.nodes.iter().any(|node| node.group.is_none()) {
        let lane = graph.groups.len();
        graph.groups.push(flowchart::Group {
            id: "__swimlane_default__".into(),
            title: String::new(),
            parent: None,
            dir: None,
        });
        for node in &mut graph.nodes {
            if node.group.is_none() {
                node.group = Some(lane);
            }
        }
    }
    Ok(graph)
}

pub fn draw(diagram: &Diagram, measure: &dyn Measure) -> Scene {
    flowchart::draw_with(diagram, measure, layout::layout, layout::draw_group)
}
