//! Session-rooted file reads and optimistic saves. Saves are never retried.
use crate::{Client, Error, escape};
use ev_protocol::{DirectoryListing, FileContent};

impl Client {
    pub fn files(&self, session: &str, path: &str) -> Result<DirectoryListing, Error> {
        self.get_json(&files_path(session, path))
    }

    pub fn file(&self, session: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json(&file_path(session, path))
    }

    pub fn save_file(&self, session: &str, file: &FileContent) -> Result<FileContent, Error> {
        self.send(&format!("/v1/sessions/{}/file", escape(session)), file)
    }
}

fn files_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/files?path={}",
        escape(session),
        escape(path)
    )
}

fn file_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/file?path={}",
        escape(session),
        escape(path)
    )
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

#[cfg(test)]
mod directory_tests {
    use super::*;

    #[test]
    fn directory_paths_encode_session_and_query() {
        assert_eq!(
            files_path("s/a?", "src/a b?#&é"),
            "/v1/sessions/s%2Fa%3F/files?path=src%2Fa%20b%3F%23%26%C3%A9"
        );
        assert_eq!(files_path("s", ""), "/v1/sessions/s/files?path=");
    }
}
