//! Session-rooted file reads and optimistic saves. Saves are never retried.
use crate::{Client, Error, escape};
use ev_protocol::{DirectoryListing, DirectoryStatus, FileContent};
use std::time::Duration;

const IMAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// A workspace's files, as `GET /v1/sessions/{id}/files/all` lists them.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct WorkspaceFiles {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub truncated: bool,
}

// read-only response metadata must never reach older servers' strict save routes.
#[derive(serde::Serialize)]
struct SaveFile<'a> {
    path: &'a str,
    content: &'a str,
    version: &'a str,
}

impl<'a> From<&'a FileContent> for SaveFile<'a> {
    fn from(file: &'a FileContent) -> Self {
        Self {
            path: &file.path,
            content: &file.content,
            version: &file.version,
        }
    }
}

impl Client {
    /// Bounded encoded raster bytes from the session's workspace, without control.
    pub fn image(&self, session: &str, path: &str) -> Result<Vec<u8>, Error> {
        self.image_bytes(&format!(
            "/v1/sessions/{}/image?path={}",
            escape(session),
            escape(path)
        ))
    }

    /// Bounded encoded raster bytes beneath an exact captured skill location.
    pub fn skill_image(&self, session: &str, skill: &str, path: &str) -> Result<Vec<u8>, Error> {
        self.image_bytes(&skill_route(session, "image", skill, path))
            .map_err(skill_refusal)
    }

    fn image_bytes(&self, path: &str) -> Result<Vec<u8>, Error> {
        self.image_bytes_with_timeout(path, IMAGE_TIMEOUT)
    }

    fn image_bytes_with_timeout(&self, path: &str, total: Duration) -> Result<Vec<u8>, Error> {
        // framing can trickle without yielding bytes to the image size limit.
        let response = crate::http::request_with_deadline(
            &self.endpoint,
            "GET",
            path,
            &self.id,
            None,
            (crate::HEAD_TIMEOUT, crate::HEAD_TIMEOUT),
            Some(total),
        )?;
        image_answer(response, path)
    }

    /// A file in the folder of a skill the session's catalog lists,
    /// named by the skill's exact location (its SKILL.md). Skill files
    /// have their own routes, so a server that predates them refuses
    /// instead of reading the workspace.
    pub fn skill_file(&self, session: &str, skill: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json_with_timeout(
            &skill_route(session, "file", skill, path),
            crate::HEAD_TIMEOUT,
        )
        .map_err(skill_refusal)
    }

    pub fn save_skill_file(
        &self,
        session: &str,
        skill: &str,
        file: &FileContent,
    ) -> Result<FileContent, Error> {
        let route = format!(
            "/v1/sessions/{}/skill/file?skill={}",
            escape(session),
            escape(skill)
        );
        self.send(&route, &SaveFile::from(file))
            .map_err(skill_refusal)
    }

    pub fn skill_files(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryListing, Error> {
        self.get_json(&(skill_route(session, "files", skill, path) + "&git=defer"))
            .map_err(skill_refusal)
    }

    pub fn skill_file_status(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryStatus, Error> {
        self.get_json(&skill_route(session, "files/status", skill, path))
            .map_err(skill_refusal)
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

    /// Every file of the session's workspace, relative to it, for a picker;
    /// at most 50,000. Older servers answer 404 without a code.
    pub fn all_files(&self, session: &str) -> Result<WorkspaceFiles, Error> {
        self.get_json(&format!("/v1/sessions/{}/files/all", escape(session)))
            .map_err(|err| match err {
                Error::Refused {
                    status: 404,
                    ref code,
                    ..
                } if code.is_empty() => Error::Invalid("Update ev to pick files".into()),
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
        self.get_json_with_timeout(&file_path(session, path), crate::HEAD_TIMEOUT)
    }

    pub fn save_file(&self, session: &str, file: &FileContent) -> Result<FileContent, Error> {
        self.send(
            &format!("/v1/sessions/{}/file", escape(session)),
            &SaveFile::from(file),
        )
    }
}

fn image_answer(response: crate::http::Response, path: &str) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    const MAX_IMAGE: u64 = 8 << 20;
    if response.status != 200 {
        return crate::answer(response, path);
    }
    let mut body = Vec::new();
    response.body.take(MAX_IMAGE + 1).read_to_end(&mut body)?;
    if body.len() as u64 > MAX_IMAGE {
        return Err(Error::Decode(format!("{path}: image exceeds 8 MiB")));
    }
    Ok(body)
}

const UNSUPPORTED: &str = "Update ev to browse files";
const SKILLS_UNSUPPORTED: &str = "Update ev to open skill files";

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
    fn file_content_keeps_old_wire_compatibility_and_optional_head() {
        let old = serde_json::json!({"path":"a", "content":"disk", "version":"v1"});
        let mut file: FileContent = serde_json::from_value(old.clone()).unwrap();
        assert!(file.git_head.is_none());
        assert_eq!(serde_json::to_value(&file).unwrap(), old);
        file.git_head = Some("HEAD".into());
        let decoded: FileContent =
            serde_json::from_value(serde_json::to_value(&file).unwrap()).unwrap();
        assert_eq!(decoded.git_head.as_deref(), Some("HEAD"));
        file.git_head = Some(String::new());
        assert_eq!(serde_json::to_value(&file).unwrap()["git_head"], "");
    }

    #[test]
    fn saves_omit_read_only_head_for_workspace_and_skill_round_trips() {
        for head in ["HEAD contents\n", ""] {
            let file = FileContent {
                path: "note.txt".into(),
                content: "before\n".into(),
                version: "v1".into(),
                git_head: Some(head.into()),
            };
            let reply = serde_json::to_string(&file).unwrap();
            let (client, task) = crate::general_tests::server(vec![reply; 4]);
            for skill in [false, true] {
                let mut draft = if skill {
                    client.skill_file("s", "/skills/SKILL.md", "note.txt")
                } else {
                    client.file("s", "note.txt")
                }
                .unwrap();
                assert_eq!(draft.git_head.as_deref(), Some(head));
                draft.content = "after\n".into();
                if skill {
                    client.save_skill_file("s", "/skills/SKILL.md", &draft)
                } else {
                    client.save_file("s", &draft)
                }
                .unwrap();
            }
            let requests = task.join().unwrap();
            for index in [1, 3] {
                assert!(requests[index].0.starts_with("POST "));
                assert_eq!(
                    requests[index].1,
                    serde_json::json!({"path":"note.txt", "content":"after\n", "version":"v1"})
                );
            }
        }
    }

    #[test]
    fn image_deadline_interrupts_trickling_chunk_framing() {
        use std::io::{BufRead, Write};
        use std::time::Instant;

        for route in [
            "/v1/sessions/s/image?path=a.png".to_string(),
            skill_route("s", "image", "/s/SKILL.md", "a.png"),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = Client::new(
                crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
                "test",
            );
            let expected = route.clone();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_nodelay(true).unwrap();
                let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {expected} HTTP/1.1\r\n"));
                while line != "\r\n" {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1;ext=").unwrap();
                // no decoded bytes arrive, but framing keeps the idle timer alive.
                for _ in 0..50 {
                    std::thread::sleep(Duration::from_millis(10));
                    if socket.write_all(b"a").is_err() {
                        return;
                    }
                }
                let _ = socket.write_all(b"\r\nx\r\n0\r\n\r\n");
            });
            let start = Instant::now();
            let result = client.image_bytes_with_timeout(&route, Duration::from_millis(80));
            let elapsed = start.elapsed();
            server.join().unwrap();
            assert!(
                matches!(result, Err(Error::Io(ref error)) if matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)),
                "{route}: {result:?} after {elapsed:?}"
            );
            assert!(elapsed < Duration::from_millis(350), "{elapsed:?}");
        }
    }

    #[test]
    fn image_answers_enforce_the_exact_limit_and_preserve_refusals() {
        let response = |status, body: Vec<u8>| crate::http::Response {
            status,
            etag: None,
            body: Box::new(std::io::Cursor::new(body)),
        };
        assert_eq!(
            image_answer(response(200, vec![0; 8 << 20]), "image")
                .unwrap()
                .len(),
            8 << 20
        );
        assert!(matches!(
            image_answer(response(200, vec![0; (8 << 20) + 1]), "image"),
            Err(Error::Decode(_))
        ));
        let error = image_answer(
            response(404, br#"{"error":"missing","code":"not_found"}"#.to_vec()),
            "image",
        )
        .unwrap_err();
        assert_eq!(error.code(), Some("not_found"));
    }

    #[test]
    fn images_read_binary_on_distinct_encoded_routes() {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            for route in [
                "/v1/sessions/s%3F/image?path=a%20%3F%23.png",
                "/v1/sessions/s/skill/image?skill=%2Fs%2FSKILL.md&path=a.png",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {route} HTTP/1.1")), "{line}");
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n\xff\x00\xfe").unwrap();
            }
        });
        assert_eq!(client.image("s?", "a ?#.png").unwrap(), [255, 0, 254]);
        assert_eq!(
            client.skill_image("s", "/s/SKILL.md", "a.png").unwrap(),
            [255, 0, 254]
        );
        server.join().unwrap();
    }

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
            skill_route("s", "file", "/skills/a?#&é/SKILL.md", "docs/a b.md"),
            "/v1/sessions/s/skill/file?skill=%2Fskills%2Fa%3F%23%26%C3%A9%2FSKILL.md&path=docs%2Fa%20b.md"
        );
    }

    #[test]
    fn skill_routes_ask_to_update_old_servers() {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            for expected in [
                "GET /v1/sessions/s/skill/file?skill=%2Fs%2FSKILL.md&path=SKILL.md ",
                "POST /v1/sessions/s/skill/file?skill=%2Fs%2FSKILL.md ",
                "GET /v1/sessions/s/skill/files?skill=%2Fs%2FSKILL.md&path=&git=defer ",
                "GET /v1/sessions/s/skill/files/status?skill=%2Fs%2FSKILL.md&path= ",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert!(line.starts_with(expected), "{expected} != {line}");
                let mut length = 0;
                while {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    line != "\r\n"
                } {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                input.read_exact(&mut vec![0; length]).unwrap();
                socket
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
        });
        let file = FileContent {
            git_head: None,
            path: "SKILL.md".into(),
            content: String::new(),
            version: String::new(),
        };
        let skill = "/s/SKILL.md";
        for error in [
            client.skill_file("s", skill, "SKILL.md").unwrap_err(),
            client.save_skill_file("s", skill, &file).unwrap_err(),
            client.skill_files("s", skill, "").unwrap_err(),
            client.skill_file_status("s", skill, "").unwrap_err(),
        ] {
            assert_eq!(error.to_string(), SKILLS_UNSUPPORTED);
        }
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

fn skill_route(session: &str, route: &str, skill: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/skill/{route}?skill={}&path={}",
        escape(session),
        escape(skill),
        escape(path)
    )
}

/// A server without skill routes answers 404 without a code (an unknown
/// session has one).
fn skill_refusal(err: Error) -> Error {
    match err {
        Error::Refused {
            status: 404,
            ref code,
            ..
        } if code.is_empty() => Error::Invalid(SKILLS_UNSUPPORTED.into()),
        err => err,
    }
}
