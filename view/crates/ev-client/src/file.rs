//! Session-rooted file reads and optimistic saves. Saves are never retried.
use crate::{Client, Error};
use ev_protocol::FileContent;
use std::fmt::Write as _;

impl Client {
    pub fn file(&self, session: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json(&file_path(session, path))
    }

    pub fn save_file(&self, session: &str, file: &FileContent) -> Result<FileContent, Error> {
        self.send(&format!("/v1/sessions/{}/file", escape(session)), file)
    }
}

fn file_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/file?path={}",
        escape(session),
        escape(path)
    )
}

fn escape(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_encode_query_delimiters_and_utf8() {
        assert_eq!(
            file_path("s", "src/a b?#&é.rs"),
            "/v1/sessions/s/file?path=src%2Fa%20b%3F%23%26%C3%A9.rs"
        );
    }
    #[test]
    fn file_refusals_keep_recovery_codes() {
        for code in ["busy", "conflict", "not_controller"] {
            let error = crate::refusal(
                409,
                format!(r#"{{"error":"retry deliberately","code":"{code}"}}"#).as_bytes(),
            );
            assert_eq!(error.code(), Some(code));
            assert!(error.to_string().contains("409"));
        }
    }
}
