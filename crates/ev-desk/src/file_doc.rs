//! The file adapter of the document host: a workspace file of a session,
//! read and saved through the data plane's file requests, which run on
//! the hub's runtime and answer a thread that is not the UI's.
//!
//! The words are the old viewer's: a file that is not text or too large
//! says what the server said (`Could not open {path}: ...`), and a refused
//! save keeps the draft and names the code
//! (`144c5067:crates/ev-view/src/session/files.rs`, `file_save_failed`).

use std::sync::Arc;

use ev_live::{
    Fate, FileContent, FileReadError, FileRequests, Hub, RequestId, Requests, SaveError,
    SessionKey, Unsupported,
};

use crate::document::{Adapter, Answer, LoadFailure, Loaded, Port, SaveFailure};

/// A file of the workspace of `session`, by its path relative to it.
pub struct FileAdapter {
    files: FileRequests,
    session: SessionKey,
    path: String,
    pub(crate) shared_root: Option<Arc<str>>,
    pub(crate) local: bool,
    pub(crate) transcript_route: Option<ev_live::DirectoryRoute>,
    // Claims from retired routes still need their original outcomes acknowledged.
    claims: Vec<(SessionKey, RequestId, Port)>,
}

impl FileAdapter {
    /// An adapter of `path` in the workspace of `session`.
    pub fn new(
        files: FileRequests,
        session: SessionKey,
        path: &str,
        shared_root: Option<Arc<str>>,
    ) -> Self {
        Self {
            files,
            session,
            path: path.to_owned(),
            shared_root,
            local: false,
            transcript_route: None,
            claims: Vec::new(),
        }
    }

    pub(crate) fn claim_ready(&self, requests: &Requests) -> bool {
        self.claims
            .iter()
            .any(|(session, id, _)| requests.fate(session, *id) != Fate::Waiting)
    }

    pub(crate) fn settle_claims(&mut self, hub: &Hub, requests: &Requests) {
        let mut at = 0;
        while let Some((session, id, _)) = self.claims.get(at) {
            let outcome = match requests.fate(session, *id) {
                Fate::Waiting => {
                    at += 1;
                    continue;
                }
                Fate::Accepted => Ok(()),
                Fate::Failed(error) => Err(error.to_string()),
                Fate::Unknown => Err("Could not tell whether control was taken: the server's answer was lost. Your draft is kept; check the session's control and try again.".into()),
            };
            let (session, id, port) = self.claims.swap_remove(at);
            hub.acknowledge(&session, id);
            port.send(Answer::Claimed(outcome));
        }
    }

    pub(crate) fn rebind(&mut self, session: &SessionKey) {
        self.session = session.clone();
    }

    pub(crate) fn is_transcript(&self) -> bool {
        self.transcript_route.is_some()
    }

    /// The session whose workspace the file is in.
    pub fn session(&self) -> &SessionKey {
        &self.session
    }
}

impl Adapter for FileAdapter {
    fn name(&self) -> &str {
        &self.path
    }

    fn load(&mut self, port: Port) {
        let files = self.files.clone();
        let transcript = self.is_transcript();
        let done = move |answer: ev_live::OpenFile| {
            let answer = match answer {
                // A journal snapshot has no editable Git baseline. Discard
                // deferred work and any inline HEAD text from older peers.
                Ok((mut file, _)) if transcript => {
                    file.git_head = None;
                    Answer::Loaded(Ok(into_loaded(file)))
                }
                Ok((file, Some(head))) => Answer::Working(
                    into_loaded(file),
                    Box::new(move |port, cancel| {
                        files.file_head(head, cancel, move |head| port.send(Answer::Head(head)));
                    }),
                ),
                Ok((file, None)) => Answer::Loaded(Ok(into_loaded(file))),
                Err(error) => Answer::Loaded(Err(load_failure(error))),
            };
            port.send(answer);
        };
        if let Some(route) = &self.transcript_route {
            self.files
                .open_file_routed(&self.session, &self.path, route.clone(), done);
        } else {
            self.files.open_file(&self.session, &self.path, done);
        }
    }

    fn save(&mut self, port: Port, text: String, version: Option<String>) {
        if self.is_transcript() {
            port.send(Answer::Saved(Err(SaveFailure::Refused {
                code: None,
                message: "session journals are read-only".into(),
            })));
            return;
        }
        // the server refuses a save that names no version as a conflict, and
        // a file always has one: without it the save has lost its base
        let Some(version) = version else {
            port.send(Answer::Saved(Err(SaveFailure::Refused {
                code: Some("save failed".to_owned()),
                message: "the file has no version to save against".to_owned(),
            })));
            return;
        };
        let file = FileContent {
            path: self.path.clone(),
            content: text,
            version,
            git_head: None,
        };
        self.files.save_file(&self.session, file, move |answer| {
            port.send(Answer::Saved(saved(answer)));
        });
    }

    fn actions(&self) -> crate::document::Actions {
        crate::document::Actions {
            reload: !self.is_transcript(),
            claim: !self.local && !self.is_transcript(),
        }
    }

    fn conflict_notice(&self) -> &str {
        if self.local {
            "The file changed on disk. Your draft is kept. Copy it before reloading and reconciling the changes."
        } else {
            crate::document::CONFLICT_NOTICE
        }
    }

    fn claim(&mut self, port: Port) {
        let id = self.files.claim(&self.session);
        self.claims.push((self.session.clone(), id, port));
    }
}

fn into_loaded(file: FileContent) -> Loaded {
    Loaded {
        text: file.content,
        version: Some(file.version),
        head: file.git_head,
    }
}

fn snapshot(file: Arc<FileContent>) -> Loaded {
    into_loaded(Arc::unwrap_or_clone(file))
}

/// What a read's answer means to the host.
pub fn loaded(answer: Result<Arc<FileContent>, FileReadError>) -> Result<Loaded, LoadFailure> {
    answer.map(snapshot).map_err(load_failure)
}

fn load_failure(error: FileReadError) -> LoadFailure {
    match error {
        FileReadError::Unsupported {
            kind: Unsupported::Other,
            message,
        } => LoadFailure::Refused(message.to_string()),
        FileReadError::Unsupported { message, .. } => LoadFailure::Unsupported(message.to_string()),
        other => LoadFailure::Failed(other.to_string()),
    }
}

/// What a save's answer means to the host.
pub fn saved(answer: Result<Arc<FileContent>, SaveError>) -> Result<Option<String>, SaveFailure> {
    match answer {
        Ok(file) => Ok(Some(file.version.clone())),
        Err(SaveError::Conflict { server }) => Err(SaveFailure::Conflict {
            now: server.map(snapshot),
        }),
        Err(SaveError::NotController) => Err(SaveFailure::Control),
        Err(SaveError::Uncertain(message)) => Err(SaveFailure::Uncertain(message.to_string())),
        Err(SaveError::Unconfirmed(message)) => Err(SaveFailure::Unconfirmed(message.to_string())),
        Err(SaveError::Refused { code, message }) => Err(SaveFailure::Refused {
            code: Some(code.to_string()),
            message: message.to_string(),
        }),
        // not sent: the draft is kept and nothing is uncertain
        Err(SaveError::Failed(error)) => Err(SaveFailure::Refused {
            code: Some("save failed".to_owned()),
            message: error.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str, version: &str) -> Arc<FileContent> {
        Arc::new(FileContent {
            path: "a".into(),
            content: text.into(),
            version: version.into(),
            git_head: Some("old".into()),
        })
    }

    #[test]
    fn a_read_gives_the_text_the_version_and_the_baseline() {
        let file = file("x", "v1");
        let text = file.content.as_ptr();
        let got = loaded(Ok(file)).unwrap();
        assert_eq!(got.text.as_ptr(), text, "the read reuses the file's text");
        assert_eq!(got.text, "x");
        assert_eq!(got.version.as_deref(), Some("v1"));
        assert_eq!(got.head.as_deref(), Some("old"));
    }

    #[test]
    fn a_file_that_is_not_text_is_not_a_failure_to_retry() {
        let binary = FileReadError::Unsupported {
            kind: Unsupported::Binary,
            message: "file must contain UTF-8 text".into(),
        };
        assert_eq!(
            loaded(Err(binary)),
            Err(LoadFailure::Unsupported(
                "file must contain UTF-8 text".into()
            ))
        );
        let gone = FileReadError::Missing("no such file or directory".into());
        assert!(matches!(loaded(Err(gone)), Err(LoadFailure::Failed(_))));
    }

    #[test]
    fn a_save_failure_keeps_its_kind() {
        assert_eq!(saved(Ok(file("x", "v2"))), Ok(Some("v2".into())));
        let server = file("theirs", "v9");
        assert_eq!(
            saved(Err(SaveError::Conflict {
                server: Some(Arc::clone(&server))
            })),
            Err(SaveFailure::Conflict {
                now: Some(Loaded {
                    text: "theirs".into(),
                    version: Some("v9".into()),
                    head: Some("old".into())
                })
            })
        );
        assert_eq!(server.content, "theirs");
        assert_eq!(
            saved(Err(SaveError::NotController)),
            Err(SaveFailure::Control)
        );
        assert!(matches!(
            saved(Err(SaveError::Uncertain("cut".into()))),
            Err(SaveFailure::Uncertain(_))
        ));
        let refused = saved(Err(SaveError::Refused {
            code: "invalid".into(),
            message: "not text".into(),
        }));
        assert_eq!(
            refused,
            Err(SaveFailure::Refused {
                code: Some("invalid".into()),
                message: "not text".into()
            })
        );
    }
}
