//! Session-rooted file reads and optimistic saves. Saves are never retried.
use crate::{Client, Error, escape};
use ev_protocol::{DirectoryListing, DirectoryStatus, FileContent};

impl Client {
    pub fn skill_file(&self, session: &str, skill: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json(&skill_path(&file_path(session, path), skill))
    }

    pub fn save_skill_file(
        &self,
        session: &str,
        skill: &str,
        file: &FileContent,
    ) -> Result<FileContent, Error> {
        self.send(
            &format!(
                "/v1/sessions/{}/skill/file?skill={}",
                escape(session),
                escape(skill)
            ),
            file,
        )
    }

    pub fn skill_files(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryListing, Error> {
        self.get_json(&skill_path(&files_path(session, path), skill))
    }

    pub fn skill_file_status(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryStatus, Error> {
        self.get_json(&skill_path(
            &format!(
                "/v1/sessions/{}/files/status?path={}",
                escape(session),
                escape(path)
            ),
            skill,
        ))
    }

    /// One directory of the session's workspace, without git status when
    /// the server can send it separately (`git_deferred`: see
    /// [`Client::file_status`]). A server that predates listings answers
    /// 404 without a code (an unknown session has one).
    pub fn files(&self, session: &str, path: &str) -> Result<DirectoryListing, Error> {
        self.get_json(&files_path(session, path))
            .map_err(|err| match err {
                Error::Refused {
                    status: 404,
                    ref code,
                    ..
                } if code.is_empty() => Error::Invalid(UNSUPPORTED.into()),
                err => err,
            })
    }

    /// Git status of the names in a directory listed with `git_deferred`.
    pub fn file_status(&self, session: &str, path: &str) -> Result<DirectoryStatus, Error> {
        self.get_json(&format!(
            "/v1/sessions/{}/files/status?path={}",
            escape(session),
            escape(path)
        ))
    }

    pub fn file(&self, session: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json(&file_path(session, path))
    }

    pub fn save_file(&self, session: &str, file: &FileContent) -> Result<FileContent, Error> {
        self.send(&format!("/v1/sessions/{}/file", escape(session)), file)
    }
}

const UNSUPPORTED: &str = "Update ev to browse files";

fn files_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/files?git=defer&path={}",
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
    fn skill_location_is_an_exact_encoded_query_value() {
        assert_eq!(
            skill_path(&file_path("s", "docs/a b.md"), "/skills/a?#&é/SKILL.md"),
            "/v1/sessions/s/skill/file?path=docs%2Fa%20b.md&skill=%2Fskills%2Fa%3F%23%26%C3%A9%2FSKILL.md"
        );
        assert_eq!(
            skill_path(&files_path("s", ""), "/skills/SKILL.md"),
            "/v1/sessions/s/skill/files?git=defer&path=&skill=%2Fskills%2FSKILL.md"
        );
    }

    #[test]
    fn skill_routes_fail_on_old_servers_without_workspace_fallback() {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            for expected in [
                "GET /v1/sessions/s/skill/file?path=SKILL.md&skill=%2Fskills%2FSKILL.md ",
                "POST /v1/sessions/s/skill/file?skill=%2Fskills%2FSKILL.md ",
                "GET /v1/sessions/s/skill/files?git=defer&path=&skill=%2Fskills%2FSKILL.md ",
                "GET /v1/sessions/s/skill/files/status?path=&skill=%2Fskills%2FSKILL.md ",
                "GET /v1/sessions/s/file?path=SKILL.md ",
                "POST /v1/sessions/s/file ",
                "GET /v1/sessions/s/files?git=defer&path= ",
                "GET /v1/sessions/s/files/status?path= ",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert!(
                    line.starts_with(expected),
                    "expected {expected}, got {line}"
                );
                let mut length = 0;
                loop {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                input.read_exact(&mut vec![0; length]).unwrap();
                write!(
                    socket,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let file = FileContent {
            path: "SKILL.md".into(),
            content: String::new(),
            version: String::new(),
        };
        for error in [
            client
                .skill_file("s", "/skills/SKILL.md", "SKILL.md")
                .unwrap_err(),
            client
                .save_skill_file("s", "/skills/SKILL.md", &file)
                .unwrap_err(),
            client.skill_files("s", "/skills/SKILL.md", "").unwrap_err(),
            client
                .skill_file_status("s", "/skills/SKILL.md", "")
                .unwrap_err(),
        ] {
            assert!(
                matches!(error, Error::Refused { status: 404, .. }),
                "{error}"
            );
        }
        assert!(client.file("s", "SKILL.md").is_err());
        assert!(client.save_file("s", &file).is_err());
        assert!(client.files("s", "").is_err());
        assert!(client.file_status("s", "").is_err());
        server.join().unwrap();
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
    fn a_server_without_listings_asks_for_an_update() {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            for body in [
                "404 page not found\n",
                r#"{"error":"no such session","code":"not_found"}"#,
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                // read the whole request: closing with unread input resets.
                let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                while input.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                write!(
                    socket,
                    "HTTP/1.1 404 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let old = client.files("s", "").unwrap_err();
        assert_eq!(old.to_string(), UNSUPPORTED);
        let unknown = client.files("s", "").unwrap_err();
        assert_eq!(unknown.code(), Some("not_found"), "{unknown}");
        server.join().unwrap();
    }

    #[test]
    fn directory_paths_encode_session_and_query() {
        assert_eq!(
            files_path("s/a?", "src/a b?#&é"),
            "/v1/sessions/s%2Fa%3F/files?git=defer&path=src%2Fa%20b%3F%23%26%C3%A9"
        );
        assert_eq!(files_path("s", ""), "/v1/sessions/s/files?git=defer&path=");
    }
}

fn skill_path(path: &str, skill: &str) -> String {
    let (session, route) = path
        .strip_prefix("/v1/sessions/")
        .and_then(|path| path.split_once('/'))
        .expect("session file route");
    format!(
        "/v1/sessions/{session}/skill/{route}&skill={}",
        escape(skill)
    )
}
