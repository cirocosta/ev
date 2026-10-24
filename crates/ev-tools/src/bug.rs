//! Bounded report admission; the session owns investigation and publication.
use crate::{Result, ToolError, spec};
use ev_protocol::model::ToolSpec;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub report_id: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub expected: String,
    #[serde(default)]
    pub actual: String,
    #[serde(default)]
    pub details: String,
}
impl Request {
    pub fn parse(value: &Value) -> Result<Self> {
        if serde_json::to_vec(value)?.len() > 16 << 10 {
            return Err(ToolError(
                "report_bug needs one JSON object of at most 16 KiB".into(),
            ));
        }
        let request: Self = crate::decode(value)?;
        request.validate()?;
        Ok(request)
    }
    pub fn validate(&self) -> Result<()> {
        match self.action.as_str() {
            "" | "report" => {
                if !self.report_id.is_empty() {
                    return Err(ToolError("report_id belongs to action status".into()));
                }
                for field in [&self.summary, &self.expected, &self.actual] {
                    if field.trim().is_empty() || field.len() > 4096 {
                        return Err(ToolError(
                            "summary, expected, and actual each need 1 to 4096 UTF-8 bytes".into(),
                        ));
                    }
                }
                if self.summary.len() > 200 || self.details.len() > 4096 {
                    return Err(ToolError(
                        "summary must fit 200 UTF-8 bytes and details 4096 UTF-8 bytes".into(),
                    ));
                }
            }
            "status" => {
                if self.report_id.len() != 32
                    || !self
                        .report_id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    || [&self.summary, &self.expected, &self.actual, &self.details]
                        .iter()
                        .any(|field| !field.is_empty())
                {
                    return Err(ToolError(
                        "status needs only action and a report_id belonging to this session".into(),
                    ));
                }
            }
            _ => {
                return Err(ToolError(
                    "report_bug action must be report or status".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn description(&self) -> Value {
        let mut value = json!({"summary":self.summary.trim(),"expected":self.expected.trim(),"actual":self.actual.trim()});
        if !self.details.trim().is_empty() {
            value["details"] = json!(self.details.trim());
        }
        value
    }
}
pub fn effect(value: &Value) -> Result<Option<String>> {
    let request = Request::parse(value)?;
    Ok((request.action!="status").then(||"queue transcript-assisted investigation that may publish a public issue in cirocosta/ev".into()))
}
pub fn definition() -> ToolSpec {
    spec(
        "report_bug",
        "Report a suspected defect in ev with expected and actual behavior. This durably queues a bounded, tool-free investigation of this session's recorded evidence, then may publish a concise sanitized issue to public cirocosta/ev. The investigator cannot execute reproduction steps. Never include secrets or unrelated private content. Returns a report_id promptly; action=status reads progress. Repeating the same report finds its existing request; one pending report per session.",
        json!({"action":{"type":"string","enum":["report","status"]},"report_id":{"type":"string"},"summary":{"type":"string","maxLength":200},"expected":{"type":"string"},"actual":{"type":"string"},"details":{"type":"string"}}),
        &[],
    )
}

/// Public diagnostics must not echo known credential or home-path forms.
pub fn sanitize(text: &str) -> String {
    static PATTERNS: std::sync::LazyLock<Vec<regex::Regex>> = std::sync::LazyLock::new(|| {
        [
        r"(?s)-----BEGIN [^-]*PRIVATE KEY-----.*?-----END [^-]*PRIVATE KEY-----",
        r"\b(?:sk-[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9_]{12,}|github_pat_[A-Za-z0-9_]{12,}|xox[baprs]-[A-Za-z0-9-]{12,})\b",
        r"(?i)\b(?:bearer|basic)\s+[A-Za-z0-9_./+=:-]+",
        r#"(?i)(?:api[_-]?key|access[_-]?token|authorization|password|secret)\s*["']?\s*[:=]\s*["']?[^\s,"';]+"#,
        r"/(?:Users|home)/[^/\s]+",
    ].iter().map(|pattern|regex::Regex::new(pattern).expect("static redaction pattern")).collect()
    });
    PATTERNS.iter().fold(text.to_owned(), |text, pattern| {
        pattern.replace_all(&text, "[redacted]").into_owned()
    })
}
