//! Validation and model-facing text for a reader's structured review.
use std::fmt::Write as _;

use crate::{
    COMMENT_DIFF, COMMENT_PLAN, COMMENT_PROMPT, COMMENT_QUESTION, COMMENT_TEST, COMMENT_TEXT,
    COMMENT_TOOL, Comment, Review,
};

impl Review {
    /// accepts bounded comments without changing historical replay decoding.
    pub fn check(&self) -> Result<(), String> {
        if self.comments.is_empty() || self.comments.len() > 50 {
            return Err("a review needs 1 to 50 comments".into());
        }
        if self.summary.len() > 8 << 10 {
            return Err("a review summary holds at most 8192 bytes".into());
        }
        for (index, comment) in self.comments.iter().enumerate() {
            comment
                .check()
                .map_err(|error| format!("comment {}: {error}", index + 1))?;
        }
        if self.text().len() > crate::MAX_INPUT_TEXT {
            return Err("rendered review must fit within 1 MB".into());
        }
        Ok(())
    }

    /// canonical input text: retries depend only on the structured review.
    pub fn text(&self) -> String {
        let mut out = format!(
            "Review: {} {} on this session. Address each one.\n",
            self.comments.len(),
            if self.comments.len() == 1 {
                "comment"
            } else {
                "comments"
            }
        );
        if !self.summary.trim().is_empty() {
            let _ = writeln!(out, "\n{}", self.summary.trim());
        }
        for (index, comment) in self.comments.iter().enumerate() {
            let _ = writeln!(out, "\n## {}. {}\n", index + 1, comment.heading());
            let quote = comment.quote.trim_end_matches('\n');
            if !quote.is_empty() {
                let quoted = match comment.kind.as_str() {
                    COMMENT_DIFF => fenced("diff", quote),
                    COMMENT_TOOL | COMMENT_TEST => fenced("", quote),
                    _ => format!("> {}", quote.replace('\n', "\n> ")),
                };
                let _ = writeln!(out, "{quoted}\n");
            }
            if !comment.comment.trim().is_empty() {
                let _ = writeln!(out, "{}", comment.comment.trim());
            }
            if !comment.suggestion.is_empty() {
                let _ = writeln!(
                    out,
                    "\nReplace exactly these lines with:\n\n{}",
                    fenced("", comment.suggestion.trim_end_matches('\n'))
                );
            }
        }
        out
    }
}

impl Comment {
    fn check(&self) -> Result<(), String> {
        if !matches!(
            self.kind.as_str(),
            COMMENT_DIFF
                | COMMENT_TEXT
                | COMMENT_PROMPT
                | COMMENT_TOOL
                | COMMENT_TEST
                | COMMENT_PLAN
                | COMMENT_QUESTION
        ) {
            return Err(format!("unknown kind {:?}", self.kind));
        }
        if self.comment.trim().is_empty() && self.suggestion.is_empty() {
            return Err("write a comment or a suggestion".into());
        }
        if self.anchor.len() > 512 || self.location.len() > 512 {
            return Err("an anchor or location holds at most 512 bytes".into());
        }
        if [&self.quote, &self.comment, &self.suggestion]
            .iter()
            .any(|text| text.len() > 8 << 10)
        {
            return Err("a quote, comment, or suggestion holds at most 8192 bytes".into());
        }
        Ok(())
    }

    fn heading(&self) -> &str {
        if !self.location.is_empty() {
            return &self.location;
        }
        match self.kind.as_str() {
            COMMENT_DIFF => "A file change",
            COMMENT_TEXT => "Your answer",
            COMMENT_PROMPT => "My prompt",
            COMMENT_TOOL => "A tool call",
            COMMENT_TEST => "A test",
            COMMENT_PLAN => "A plan step",
            COMMENT_QUESTION => "Your question",
            _ => &self.kind,
        }
    }
}

fn fenced(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}{language}\n{text}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review() -> Review {
        Review {
            summary: "Check this".into(),
            comments: vec![Comment {
                kind: COMMENT_DIFF.into(),
                comment: "why?".into(),
                ..Comment::default()
            }],
        }
    }

    #[test]
    fn review_limits_use_utf8_bytes_and_allow_suggestion_only_comments() {
        let mut r = review();
        r.summary = "é".repeat(4096);
        r.comments[0].quote = "q".repeat(8192);
        r.comments[0].anchor = "a".repeat(512);
        r.comments[0].location = "l".repeat(512);
        r.comments[0].suggestion = "s".repeat(8192);
        r.comments[0].comment.clear();
        assert!(r.check().is_ok());
        r.summary.push('é');
        assert!(r.check().is_err());
        for field in [
            "quote",
            "comment",
            "suggestion",
            "anchor",
            "location",
            "kind",
        ] {
            let mut r = review();
            let c = &mut r.comments[0];
            match field {
                "quote" => c.quote = "q".repeat(8193),
                "comment" => c.comment = "c".repeat(8193),
                "suggestion" => c.suggestion = "s".repeat(8193),
                "anchor" => c.anchor = "a".repeat(513),
                "location" => c.location = "l".repeat(513),
                _ => c.kind = "unknown".into(),
            }
            assert!(r.check().is_err(), "{field}");
        }
        let mut r = review();
        r.comments[0].comment = " \n".into();
        assert!(r.check().is_err());
        r.comments.clear();
        assert!(r.check().is_err());
        r.comments = vec![review().comments.remove(0); 50];
        assert!(r.check().is_ok());
        r.comments.push(r.comments[0].clone());
        assert!(r.check().is_err());
    }

    #[test]
    fn review_text_keeps_summary_location_quotes_and_safe_suggestion_fences() {
        let mut r = review();
        r.comments[0].location = "src/example.rs:1".into();
        r.comments[0].quote = "```old```".into();
        r.comments[0].suggestion = "````replacement````\n".into();
        let text = r.text();
        assert!(text.contains("\nCheck this\n"));
        assert!(text.contains("## 1. src/example.rs:1"));
        assert!(text.contains("````diff\n```old```\n````"));
        assert!(text.contains("`````\n````replacement````\n`````"));
        r.comments[0].kind = COMMENT_TEXT.into();
        r.comments[0].quote = "first\nsecond\n".into();
        assert!(r.text().contains("> first\n> second"));
    }
}
