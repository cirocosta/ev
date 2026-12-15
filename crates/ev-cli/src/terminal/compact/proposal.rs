//! Literal excerpts from proposed file arguments, without reading the target.
use super::{FIELD, Tools, feed};
use ev_protocol::{Approval, ToolCall};
use std::fmt::Write as _;

pub(super) enum Proposal {
    Write(Fragment),
    Edit {
        total: usize,
        pairs: Vec<(Fragment, Fragment)>,
    },
}

pub(super) struct Fragment {
    text: String,
    clipped: bool,
}

impl Fragment {
    fn new(text: &str) -> Self {
        let prefix = feed::grapheme_prefix(text, FIELD);
        Self {
            text: prefix.into(),
            clipped: prefix.len() < text.len(),
        }
    }

    fn append(&self, out: &mut String, marker: &str, width: usize, rows: usize, show_end: bool) {
        if self.text.is_empty() && !self.clipped {
            out.push_str("\n    (empty)");
            return;
        }
        let text = super::super::display_text_with(&self.text, |ch| ch == '\t');
        let mut left = rows;
        for line in text.split_terminator('\n') {
            for range in feed::wrap_line(line, width, feed::Wrap::Literal) {
                if left == 0 {
                    out.push_str("\n    … truncated");
                    return;
                }
                let prefix = if range.start == 0 { marker } else { "┊" };
                let _ = write!(out, "\n  {prefix} {}", &line[range]);
                left -= 1;
            }
        }
        if self.clipped {
            out.push_str("\n    … truncated");
        } else if show_end && self.text.ends_with('\n') {
            out.push_str("\n    [ends in \\n]");
        }
    }
}

impl Proposal {
    pub(super) fn from_call(call: &ToolCall) -> Option<Self> {
        let args = &call.arguments;
        if !matches!(call.name.as_str(), "write_file" | "edit_file")
            || args["path"].as_str()?.is_empty()
        {
            return None;
        }
        if call.name == "write_file" {
            return Some(Self::Write(Fragment::new(args["content"].as_str()?)));
        }

        let edits = match args.get("edits") {
            Some(list) if !list.is_null() => {
                if args.get("old_string").is_some() || args.get("new_string").is_some() {
                    return None;
                }
                list.as_array()?.as_slice()
            }
            _ => std::slice::from_ref(args),
        };
        if edits.is_empty() {
            return None;
        }
        let mut pairs = Vec::new();
        for edit in edits.iter().take(2) {
            let old = edit["old_string"].as_str()?;
            if old.is_empty() {
                return None;
            }
            let new = match edit.get("new_string") {
                None if args["edits"].is_null() => "",
                value => value?.as_str()?,
            };
            pairs.push((Fragment::new(old), Fragment::new(new)));
        }
        Some(Self::Edit {
            total: edits.len(),
            pairs,
        })
    }

    fn append(&self, out: &mut String, width: usize) {
        match self {
            Self::Write(content) => {
                out.push_str("\n  Proposed file contents");
                content.append(out, "│", width, 8, false);
            }
            Self::Edit { total, pairs } => {
                let rows = 4 / pairs.len();
                for (index, (old, new)) in pairs.iter().enumerate() {
                    out.push_str("\n  Proposed edit");
                    if *total > 1 {
                        let _ = write!(out, " {}/{total}", index + 1);
                    }
                    // a trailing newline otherwise disappears in split_terminator.
                    let show_end = !old.clipped
                        && !new.clipped
                        && old.text.ends_with('\n') != new.text.ends_with('\n');
                    old.append(out, "-", width, rows, show_end);
                    new.append(out, "+", width, rows, show_end);
                }
                if *total > pairs.len() {
                    let _ = write!(out, "\n  … {} more", total - pairs.len());
                }
            }
        }
    }
}

pub(super) fn reader_declined(approval: &Approval, decision: &ev_protocol::Decision) -> bool {
    // The server records a reason when the turn ends while waiting.
    // Nobody declined that request.
    !decision.approved
        && decision.reason.is_empty()
        && approval.delegation.is_empty()
        && !approval.id.is_empty()
        && approval.id == decision.approval
}

impl Tools {
    fn approval_index(&self, approval: &Approval) -> Option<usize> {
        if !approval.delegation.is_empty() {
            return None;
        }
        let index = self.pending.iter().position(|c| c.id == approval.call_id)?;
        let call = &self.pending[index];
        (call.unique
            && call.name == approval.tool
            && (call.parent.is_empty()
                || self.pending.iter().any(|p| {
                    p.parent.is_empty()
                        && p.id == call.parent
                        && p.name == ev_protocol::CODEMODE_TOOL
                })))
        .then_some(index)
    }

    pub(in crate::terminal) fn decision(
        &mut self,
        approval: &Approval,
        decision: &ev_protocol::Decision,
    ) {
        if reader_declined(approval, decision)
            && let Some(index) = self.approval_index(approval)
        {
            self.pending[index].declined = true;
        }
    }

    pub(in crate::terminal) fn append_proposal(
        &self,
        out: &mut String,
        approval: &Approval,
        columns: usize,
    ) {
        if columns >= 20
            && let Some(index) = self.approval_index(approval)
            && let Some(proposal) = &self.pending[index].proposal
        {
            // leave room for the report margin and the fragment marker.
            proposal.append(out, columns - 7);
        }
    }
}
