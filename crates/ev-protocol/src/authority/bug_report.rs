//! Bug reports: each is queued by a turn, investigated to a finding and then
//! published or dismissed.
use super::{AuthoritativeState, Result, hex, json, list, number, payload, present, text};
use crate::Time;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Maximum work reservations per report before publication or during reconciliation.
pub const MAX_BUG_REPORT_ATTEMPTS: u64 = 3;

impl AuthoritativeState {
    /// The bug report queued as `id`.
    pub fn bug_report(&self, id: &str) -> Option<&Value> {
        self.bug_reports.iter().find(|r| text(r, "id") == id)
    }
    pub(super) fn check_bug(&self, c: &Value) -> Result<()> {
        if !hex(text(c, "id"), 32) {
            return Err("bug report change needs a valid ID".into());
        }
        if text(c, "action") == "queue" {
            return self.check_bug_queue(c);
        }
        let r = self.bug_report(text(c, "id")).ok_or("unknown bug report")?;
        match text(c, "action") {
            "ready" | "dismissed" => {
                if text(r, "phase") != "queued" || !present(c, "finding") {
                    return Err("only a queued report can accept a finding".into());
                }
                check_finding(&c["finding"])?;
                if (text(c, "action") == "ready")
                    == (text(&c["finding"], "disposition") == "dismiss")
                {
                    return Err("finding disposition does not match its transition".into());
                }
            }
            "publishing" => {
                if text(r, "phase") != "ready" {
                    return Err("only a ready report can begin publication".into());
                }
            }
            "submitted" => {
                let issue = text(c, "url").strip_prefix("https://github.com/cirocosta/ev/issues/");
                if !matches!(text(r, "phase"), "ready" | "publishing")
                    || issue.is_none_or(|s| {
                        s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit())
                    })
                {
                    return Err(
                        "submission needs a ready or publishing report and an ev issue URL".into(),
                    );
                }
            }
            "attempt" => {
                if bug_report_finished(r) || number(r, "attempts") >= MAX_BUG_REPORT_ATTEMPTS {
                    return Err("only a report with attempts remaining can start work".into());
                }
            }
            action @ ("failed" | "publication_unknown") => {
                let phase = text(r, "phase");
                if bug_report_finished(r)
                    || (phase == "publishing") != (action == "publication_unknown")
                    || text(c, "error").trim().is_empty()
                    || text(c, "error").len() > 500
                {
                    return Err(
                        "terminal report failure must preserve publication uncertainty".into(),
                    );
                }
            }
            "error" => {
                if bug_report_finished(r)
                    || text(c, "error").trim().is_empty()
                    || text(c, "error").len() > 500
                {
                    return Err("failure needs a pending report and a bounded error".into());
                }
            }
            _ => return Err("unknown bug report transition".into()),
        }
        Ok(())
    }
    fn check_bug_queue(&self, c: &Value) -> Result<()> {
        let request = payload(c, "request")?;
        payload(c, "settings")?;
        if self.turn.as_deref() != Some(text(c, "turn"))
            || text(c, "turn").is_empty()
            || text(c, "call").is_empty()
            || number(c, "through") != self.last_seq
            || text(c, "id") != bug_report_id(text(&self.session, "id"), request)
        {
            return Err("bug report must bind the current session turn and boundary".into());
        }
        for field in ["summary", "expected", "actual"] {
            if text(request, field).trim().is_empty() || text(request, field).len() > 4096 {
                return Err(
                    "summary, expected, and actual must each contain 1 to 4096 UTF-8 bytes".into(),
                );
            }
        }
        if text(request, "summary").len() > 200 || text(request, "details").len() > 4096 {
            return Err("summary must fit 200 UTF-8 bytes and details 4096 UTF-8 bytes".into());
        }
        if self.bug_report(text(c, "id")).is_some() {
            return Err("bug report is already queued".into());
        }
        if self.bug_reports.len() >= 32 {
            return Err("this session reached its 32 bug-report limit".into());
        }
        if self.bug_reports.iter().any(|r| !bug_report_finished(r)) {
            return Err(
                "this session already has a pending bug report; check its status first".into(),
            );
        }
        Ok(())
    }
    pub(super) fn retain_bug(&mut self, c: &Value, at: Time) {
        if text(c, "action") == "queue" {
            self.bug_reports.push(json!({"id":c["id"],"request":c["request"],"settings":c["settings"],
                "turn":c["turn"],"call":c["call"],"through":c["through"],"created":at,"phase":"queued","build":c["build"]}));
            return;
        }
        let r = self
            .bug_reports
            .iter_mut()
            .find(|r| text(r, "id") == text(c, "id"))
            .expect("validated report");
        match text(c, "action") {
            "attempt" => {
                r["attempts"] = json!(number(r, "attempts") + 1);
                r["last_attempt"] = json!(at);
                return;
            }
            "error" => {
                r["error"] = c["error"].clone();
                return;
            }
            "failed" | "publication_unknown" => {
                r["phase"] = c["action"].clone();
                r["error"] = c["error"].clone();
                return;
            }
            _ => {}
        }
        r["phase"] = c["action"].clone();
        r["error"] = json!("");
        if text(c, "action") == "publishing" && present(r, "attempts") {
            // The POST may still lose its reply. Preserve a separate,
            // read-only reconciliation budget even on a last-try POST.
            r["attempts"] = json!(0);
            r.as_object_mut()
                .expect("retained report")
                .remove("last_attempt");
        }
        if present(c, "finding") {
            r["finding"] = c["finding"].clone();
        }
        if text(c, "action") == "submitted" {
            r["url"] = c["url"].clone();
        }
    }
}
fn check_finding(f: &Value) -> Result<()> {
    let disposition = text(f, "disposition");
    if !matches!(disposition, "report" | "dismiss" | "duplicate") {
        return Err("finding disposition must be report, duplicate, or dismiss".into());
    }
    if text(f, "summary").trim().is_empty() {
        return Err("finding summary is missing".into());
    }
    for (field, limit) in [
        ("summary", 2000),
        ("notes", 3000),
        ("title", 150),
        ("expected", 2000),
        ("actual", 2000),
    ] {
        if text(f, field).len() > limit {
            return Err("finding text exceeds its UTF-8 limit".into());
        }
    }
    let evidence = list(f, "evidence");
    if disposition == "report"
        && (["title", "expected", "actual"]
            .iter()
            .any(|field| text(f, field).trim().is_empty())
            || evidence.is_empty())
    {
        return Err("a report needs a title, expected/actual behavior, and source evidence".into());
    }
    if (disposition == "duplicate") != (number(f, "duplicate") > 0) {
        return Err("only duplicate findings need an existing issue number".into());
    }
    if evidence.len() > 6 {
        return Err("a finding permits at most six evidence excerpts".into());
    }
    for entry in evidence {
        if number(entry, "seq") == 0
            || text(entry, "quote").trim().is_empty()
            || text(entry, "quote").len() > 300
        {
            return Err(
                "evidence needs a source sequence and a quote of at most 300 UTF-8 bytes".into(),
            );
        }
    }
    Ok(())
}
pub fn bug_report_finished(report: &Value) -> bool {
    matches!(
        text(report, "phase"),
        "submitted" | "dismissed" | "failed" | "publication_unknown"
    )
}

/// Stable identity shared by bug admission and the authoritative fold.
pub fn bug_report_id(session: &str, request: &Value) -> String {
    // ids from the Go implementation hash a struct marshalled in declaration
    // order, with no empty details; this keeps them stable.
    let mut fields = vec![
        format!("\"summary\":{}", go_string(text(request, "summary").trim())),
        format!(
            "\"expected\":{}",
            go_string(text(request, "expected").trim())
        ),
        format!("\"actual\":{}", go_string(text(request, "actual").trim())),
    ];
    if !text(request, "details").trim().is_empty() {
        fields.push(format!(
            "\"details\":{}",
            go_string(text(request, "details").trim())
        ));
    }
    let data = format!("ev bug report\0{session}\0{{{}}}", fields.join(","));
    format!("{:x}", Sha256::digest(data.as_bytes()))[..32].into()
}
fn go_string(value: &str) -> String {
    serde_json::to_string(value)
        .expect("string is serializable")
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
