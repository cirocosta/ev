//! Native text-file access and scoped workspace browsing. Saves are never retried.
use crate::{Client, Error, decode, escape};
use ev_protocol::{DirectoryListing, DirectoryStatus, FILE_WITH_HEAD_JSON_BYTES, FileContent};
use std::time::Duration;

pub(crate) const IMAGE_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const MAX_IMAGE_BYTES: usize = 8 << 20;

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
pub(crate) struct SaveFile<'a> {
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
    /// have their own routes, apart from the workspace's.
    pub fn skill_file(&self, session: &str, skill: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json_bounded(
            &skill_route(session, "file", skill, path),
            crate::HEAD_TIMEOUT,
            FILE_WITH_HEAD_JSON_BYTES as u64,
        )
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
        decode(
            &route,
            &self.exchange("PUT", &route, &SaveFile::from(file))?,
        )
    }

    pub fn skill_files(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryListing, Error> {
        self.get_json(&skill_route(session, "files", skill, path))
    }

    pub fn skill_file_status(
        &self,
        session: &str,
        skill: &str,
        path: &str,
    ) -> Result<DirectoryStatus, Error> {
        self.get_json(&skill_route(session, "files/status", skill, path))
    }

    /// One directory of the session's workspace, without git status when
    /// the server can send it separately (`git_deferred`: see
    /// [`Client::file_status`]).
    pub fn files(&self, session: &str, path: &str) -> Result<DirectoryListing, Error> {
        self.get_json(&files_path(session, path))
    }

    /// Every file of the session's workspace, relative to it, for a picker;
    /// at most 50,000.
    pub fn all_files(&self, session: &str) -> Result<WorkspaceFiles, Error> {
        self.get_json(&format!("/v1/sessions/{}/files/all", escape(session)))
    }

    /// Git status of the names in a directory listed with `git_deferred`.
    pub fn file_status(&self, session: &str, path: &str) -> Result<DirectoryStatus, Error> {
        self.get_json(&status_path(session, path))
    }

    /// Read existing server-accessible text; relative paths use the session cwd.
    /// Pod snapshots retain confined relative paths.
    pub fn file(&self, session: &str, path: &str) -> Result<FileContent, Error> {
        self.get_json_bounded(
            &file_path(session, path, false),
            crate::HEAD_TIMEOUT,
            FILE_WITH_HEAD_JSON_BYTES as u64,
        )
    }

    /// Ask for working text and its save version without Git. Older servers
    /// ignore the query flag and include the baseline in the same response.
    pub fn file_working(&self, session: &str, path: &str) -> Result<WorkingFile, Error> {
        self.get_json_bounded(
            &file_path(session, path, true),
            crate::HEAD_TIMEOUT,
            FILE_WITH_HEAD_JSON_BYTES as u64,
        )
    }

    /// Fetch HEAD using the `head_version` from [`Client::file_working`], not
    /// the save version. The token binds the working version and resolved path,
    /// not the Git commit. An empty string is a known empty baseline; `None`
    /// means unavailable or stale. A removed file returns a 404 error instead.
    /// Keep the working draft on follow-up failure and apply a baseline only
    /// to the load that requested it.
    pub fn file_head(&self, session: &str, working: &WorkingFile) -> Result<Option<String>, Error> {
        let Some(version) = &working.head_version else {
            return Ok(working.file.git_head.clone());
        };
        let route = file_head_path(session, &working.file.path, version);
        let reply: FileHead = self.get_json_with_timeout(&route, crate::HEAD_TIMEOUT)?;
        Ok(reply.git_head)
    }

    /// Versioned native save, following symlinks without replacing them.
    /// Pod saves are refused while open.
    pub fn save_file(&self, session: &str, file: &FileContent) -> Result<FileContent, Error> {
        let route = format!("/v1/sessions/{}/file", escape(session));
        decode(
            &route,
            &self.exchange("PUT", &route, &SaveFile::from(file))?,
        )
    }
}

fn image_answer(response: crate::http::Response, path: &str) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    if response.status != 200 {
        return crate::answer(response, path);
    }
    let mut body = Vec::new();
    response
        .body
        .take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut body)?;
    if body.len() > MAX_IMAGE_BYTES {
        return Err(Error::Decode(format!("{path}: image exceeds 8 MiB")));
    }
    Ok(body)
}

pub(crate) fn status_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/files/status?path={}",
        escape(session),
        escape(path)
    )
}

pub(crate) fn files_path(session: &str, path: &str) -> String {
    format!(
        "/v1/sessions/{}/files?path={}",
        escape(session),
        escape(path)
    )
}

pub(crate) fn file_path(session: &str, path: &str, defer_head: bool) -> String {
    let suffix = if defer_head { "&git_head=defer" } else { "" };
    format!(
        "/v1/sessions/{}/file?path={}{suffix}",
        escape(session),
        escape(path)
    )
}

pub(crate) fn file_head_path(session: &str, path: &str, version: &str) -> String {
    format!(
        "/v1/sessions/{}/file/head?path={}&version={}",
        escape(session),
        escape(path),
        escape(version)
    )
}

/// Working text, its save version, and the token for a separate HEAD lookup.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct WorkingFile {
    #[serde(flatten)]
    pub file: FileContent,
    /// Opaque token for the HEAD lookup, absent on older servers.
    pub head_version: Option<String>,
    /// The server recognized a conditional working-file check.
    #[serde(default)]
    pub conditional: bool,
}

#[derive(serde::Deserialize)]
pub(crate) struct FileHead {
    pub git_head: Option<String>,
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
            let (client, task) = crate::tests::server(vec![reply; 4]);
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
                assert!(requests[index].0.starts_with("PUT "));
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
                matches!(result, Err(Error::Io(ref error)) if error.kind() == std::io::ErrorKind::TimedOut),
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
            lineage: None,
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
            file_path("s", "src/a b?#&é.rs", false),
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
    fn skill_routes_name_the_skill_and_surface_refusals() {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            for expected in [
                "GET /v1/sessions/s/skill/file?skill=%2Fs%2FSKILL.md&path=SKILL.md ",
                "PUT /v1/sessions/s/skill/file?skill=%2Fs%2FSKILL.md ",
                "GET /v1/sessions/s/skill/files?skill=%2Fs%2FSKILL.md&path= ",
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
            assert!(
                matches!(error, Error::Refused { status: 404, .. }),
                "{error}"
            );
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
    fn directory_paths_encode_session_and_query() {
        assert_eq!(
            files_path("s/a?", "src/a b?#&é"),
            "/v1/sessions/s%2Fa%3F/files?path=src%2Fa%20b%3F%23%26%C3%A9"
        );
        assert_eq!(files_path("s", ""), "/v1/sessions/s/files?path=");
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

#[cfg(test)]
mod async_tests {
    //! The async file calls against a scripted server: the same routes,
    //! bodies and refusals as the blocking ones.
    use crate::Error;
    use crate::scripted::{ok, refused, serve};
    use ev_protocol::FileContent;

    fn file(version: &str, content: &str) -> FileContent {
        FileContent {
            path: "src/a b.rs".into(),
            content: content.into(),
            version: version.into(),
            git_head: Some("HEAD text".into()),
        }
    }

    #[tokio::test]
    async fn a_read_asks_for_the_encoded_path_and_gives_the_version() {
        let body =
            r#"{"path":"src/a b.rs","content":"fn main() {}\n","version":"v1","git_head":"old"}"#;
        let (transport, mut seen, task) = serve(vec![ok(body)]).await;
        let read = transport.file("s/1", "src/a b.rs").await.unwrap();
        let request = seen.recv().await.unwrap();
        assert!(
            request
                .head
                .starts_with("GET /v1/sessions/s%2F1/file?path=src%2Fa%20b.rs HTTP/1.1"),
            "{}",
            request.head
        );
        assert_eq!(
            (read.version.as_str(), read.content.as_str()),
            ("v1", "fn main() {}\n")
        );
        assert_eq!(read.git_head.as_deref(), Some("old"));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn deferred_read_and_head_use_distinct_routes_and_preserve_empty() {
        let (transport, mut seen, task) = serve(vec![
            ok(r#"{"path":"a b","content":"working","version":"save","head_version":"v&1"}"#),
            ok(r#"{"git_head":""}"#),
            ok(r#"{"git_head":null}"#),
        ])
        .await;
        let working = transport.file_working("s/1", "a b").await.unwrap();
        assert_eq!(working.file.content, "working");
        assert_eq!(working.file.version, "save");
        assert_eq!(working.file.git_head, None);
        assert!(
            seen.recv()
                .await
                .unwrap()
                .head
                .starts_with("GET /v1/sessions/s%2F1/file?path=a%20b&git_head=defer HTTP/1.1")
        );
        for expected in [Some(String::new()), None] {
            assert_eq!(
                transport.file_head("s/1", &working).await.unwrap(),
                expected
            );
            assert!(
                seen.recv().await.unwrap().head.starts_with(
                    "GET /v1/sessions/s%2F1/file/head?path=a%20b&version=v%261 HTTP/1.1"
                )
            );
        }
        task.await.unwrap();
    }

    #[tokio::test]
    async fn conditional_working_reads_accept_null_and_legacy_full_replies() {
        let (transport, mut seen, task) = serve(vec![
            ok("null"),
            ok(r#"{"path":"a b","content":"unchanged","version":"v&1","git_head":"old"}"#),
            ok(r#"{"path":"a b","content":"changed","version":"v2","head_version":"head"}"#),
            ok(r#"{"path":"a b","content":"current","version":"v3","head_version":"head","conditional":true}"#),
        ])
        .await;
        for expected in [
            None,
            Some(("unchanged", "v&1", None, false)),
            Some(("changed", "v2", Some("head"), false)),
            Some(("current", "v3", Some("head"), true)),
        ] {
            let answer = transport
                .file_working_if_changed("s/1", "a b", "v&1")
                .await
                .unwrap();
            assert_eq!(
                answer.as_ref().map(|working| (
                    working.file.content.as_str(),
                    working.file.version.as_str(),
                    working.head_version.as_deref(),
                    working.conditional
                )),
                expected
            );
            assert!(seen.recv().await.unwrap().head.starts_with(
                "GET /v1/sessions/s%2F1/file?path=a%20b&git_head=defer&known_version=v%261 HTTP/1.1"
            ));
        }
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_save_puts_path_content_and_version_only_and_answers_the_new_version() {
        let reply = r#"{"path":"src/a b.rs","content":"new\n","version":"v2"}"#;
        let (transport, mut seen, task) = serve(vec![ok(reply), ok("not JSON")]).await;
        let saved = transport
            .save_file("s", &file("v1", "new\n"))
            .await
            .unwrap();
        let request = seen.recv().await.unwrap();
        assert!(request.head.starts_with("PUT /v1/sessions/s/file HTTP/1.1"));
        assert_eq!(
            request.body,
            r#"{"path":"src/a b.rs","content":"new\n","version":"v1"}"#
        );
        assert_eq!(saved.version, "v2");
        let error = transport
            .save_file("s", &file("v1", "new\n"))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Decode(text) if text.starts_with("/v1/sessions/s/file:")));
        assert_eq!(seen.recv().await.unwrap().body, request.body);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn the_blocking_and_async_saves_put_the_same_bytes() {
        let reply = r#"{"path":"p","content":"c","version":"v2"}"#;
        let (client, blocking) = crate::tests::server(vec![reply.into()]);
        client.save_file("s", &file("v1", "c")).unwrap();
        let blocking = blocking.join().unwrap();
        let (transport, mut seen, task) = serve(vec![ok(reply)]).await;
        transport.save_file("s", &file("v1", "c")).await.unwrap();
        let asynchronous = seen.recv().await.unwrap();
        task.await.unwrap();
        assert_eq!(blocking[0].1.to_string(), {
            let value: serde_json::Value = serde_json::from_str(&asynchronous.body).unwrap();
            value.to_string()
        });
    }

    #[tokio::test]
    async fn refusals_keep_their_status_code_and_words() {
        let conflict = r#"{"error":"file changed; reload it before saving","code":"conflict"}"#;
        let binary = r#"{"error":"file must be UTF-8 text of at most 1 MB","code":"invalid"}"#;
        let (transport, _seen, task) = serve(vec![
            refused("409 Conflict", conflict),
            refused("400 Bad Request", binary),
            refused(
                "404 Not Found",
                r#"{"error":"no such file or directory","code":"not_found"}"#,
            ),
        ])
        .await;
        let error = transport
            .save_file("s", &file("v1", "x"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Refused { status: 409, .. }),
            "{error}"
        );
        assert_eq!(error.code(), Some("conflict"));
        let error = transport.file("s", "big.bin").await.unwrap_err();
        assert_eq!(error.code(), Some("invalid"));
        assert!(error.to_string().contains("at most 1 MB"), "{error}");
        let error = transport.file("s", "gone").await.unwrap_err();
        assert_eq!(error.code(), Some("not_found"));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_lost_connection_is_an_io_error_and_a_save_is_not_sent_again() {
        let reply = r#"{"path":"src/a b.rs","content":"y","version":"v2"}"#;
        let (transport, mut seen, server) = serve(vec![String::new(), ok(reply)]).await;
        let error = transport
            .save_file("s", &file("v1", "x"))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Io(_)), "{error:?}");
        // the success must still be waiting for the next explicit save.
        transport.save_file("s", &file("v1", "y")).await.unwrap();
        server.await.unwrap();
        for body in [
            r#"{"path":"src/a b.rs","content":"x","version":"v1"}"#,
            r#"{"path":"src/a b.rs","content":"y","version":"v1"}"#,
        ] {
            assert_eq!(seen.recv().await.unwrap().body, body);
        }
    }
}
