/// Local file-preview budgets; message rendering has its own policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_mermaid_diagrams: usize,
    pub max_mermaid_bytes: usize,
    pub max_mermaid_marks: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_mermaid_diagrams: 50,
            max_mermaid_bytes: 16 * 1024,
            max_mermaid_marks: 768,
        }
    }
}

impl Limits {
    pub(crate) fn diagram_problem(self, source: &str) -> Option<String> {
        if source.len() > self.max_mermaid_bytes {
            return Some(format!(
                "diagram exceeds {} bytes; showing source",
                self.max_mermaid_bytes
            ));
        }
        let marks = source
            .chars()
            .filter(|c| matches!(c, '\n' | ';' | '-' | '[' | '(' | '{'));
        if marks.take(self.max_mermaid_marks.saturating_add(1)).count() > self.max_mermaid_marks {
            return Some(format!(
                "diagram exceeds {} structural marks; showing source",
                self.max_mermaid_marks
            ));
        }
        None
    }
}
