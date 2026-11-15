//! Reading and saving one text file of a session's workspace: the typed
//! answers of [`Hub::read_file`](crate::Hub::read_file) and
//! [`Hub::save_file`](crate::Hub::save_file).
//!
//! The server serves text only: UTF-8 without a NUL, at most
//! [`MAX_FILE_BYTES`], a regular file. It refuses anything else with the
//! code `invalid` and words, so the kind of a refusal is read from those
//! words here, once, and the application matches on a type.

use std::sync::Arc;

use ev_client::Error;
use ev_protocol::FileContent;

use crate::request::RequestError;

/// The most bytes of text the server reads or saves.
pub const MAX_FILE_BYTES: usize = 1 << 20;

/// Why the server does not serve a file as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// Not UTF-8 text.
    Binary,
    /// Larger than [`MAX_FILE_BYTES`].
    Oversized,
    /// The server's one message for a file that is binary or oversized,
    /// which it does not tell apart.
    BinaryOrOversized,
    /// Another `invalid` refusal (a special file, a path the server does
    /// not allow); the message says which.
    Other,
}

/// Why a file was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileReadError {
    /// The server will not serve the file as text.
    Unsupported {
        kind: Unsupported,
        message: Arc<str>,
    },
    /// There is no such file.
    Missing(Arc<str>),
    /// The request failed: the connection, the machine, the bound on
    /// file requests, or another refusal.
    Failed(RequestError),
}

impl From<RequestError> for FileReadError {
    fn from(error: RequestError) -> Self {
        Self::Failed(error)
    }
}

impl std::fmt::Display for FileReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported { message, .. } | Self::Missing(message) => f.write_str(message),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

/// Why a file was not saved. In every case the caller still has its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The file changed on the server since the version the save named.
    /// Nothing was written. `server` is what the server has now: `None`
    /// when it could not be read again (deleted, or unsupported now).
    Conflict { server: Option<Arc<FileContent>> },
    /// The save may or may not have happened: the connection was lost,
    /// the answer could not be read, or a proxy answered in the server's
    /// place. It was not sent again.
    Uncertain(Arc<str>),
    /// The server's own word (`saved_uncertain`): it replaced the file
    /// but could not confirm it. This one is known to have happened.
    Unconfirmed(Arc<str>),
    /// Another client controls the session.
    NotController,
    /// The server refused with this code and these words (`invalid` for
    /// text it will not take, `not_found`, ...).
    Refused { code: Arc<str>, message: Arc<str> },
    /// The request failed before it was sent: the machine is unknown, or
    /// there are too many file requests.
    Failed(RequestError),
}

impl From<RequestError> for SaveError {
    fn from(error: RequestError) -> Self {
        Self::Failed(error)
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { .. } => f.write_str("the file changed on the server"),
            Self::Uncertain(message)
            | Self::Unconfirmed(message)
            | Self::Refused { message, .. } => f.write_str(message),
            Self::NotController => f.write_str("another client controls this session"),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

fn words(error: &Error) -> Arc<str> {
    match error {
        Error::Refused { text, .. } if !text.is_empty() => text.as_str().into(),
        other => other.to_string().into(),
    }
}

/// The typed reason a read failed.
pub(crate) fn read_error(error: &Error) -> FileReadError {
    let message = words(error);
    match error.code() {
        Some("not_found") => FileReadError::Missing(message),
        Some("invalid") => {
            let kind = if message.contains("UTF-8 text of at most") {
                Unsupported::BinaryOrOversized
            } else if message.contains("UTF-8") {
                Unsupported::Binary
            } else if message.contains("at most 1 MB") {
                Unsupported::Oversized
            } else {
                Unsupported::Other
            };
            FileReadError::Unsupported { kind, message }
        }
        _ => FileReadError::Failed(RequestError::Failed(message)),
    }
}

/// The typed reason a save failed, without the conflict's `server`,
/// which the caller reads.
pub(crate) fn save_error(error: &Error) -> SaveError {
    let message = words(error);
    match (error, error.code()) {
        (_, Some("conflict")) => SaveError::Conflict { server: None },
        (_, Some("not_controller")) => SaveError::NotController,
        (_, Some("saved_uncertain")) => SaveError::Unconfirmed(message),
        // everything that can fail after the request left may hide a save
        // that happened: the connection, a body that is no file (the
        // server answered 200 and the client could not read it), and the
        // answers a proxy gives during a cut or a crash, which carry no
        // code of the server's: a refusal without a code is never taken
        // as proof that nothing was written.
        (Error::Io(_) | Error::Decode(_), _) => SaveError::Uncertain(
            format!("{message}; the save may have completed")
                .as_str()
                .into(),
        ),
        (Error::Refused { code, .. }, _) if code.is_empty() => SaveError::Uncertain(
            format!("{message}; the save may have completed")
                .as_str()
                .into(),
        ),
        (Error::Refused { code, .. }, _) => SaveError::Refused {
            code: code.as_str().into(),
            message,
        },
        _ => SaveError::Failed(RequestError::Failed(message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(code: &str, text: &str) -> Error {
        Error::Refused {
            status: 400,
            code: code.into(),
            text: text.into(),
        }
    }

    #[test]
    fn the_servers_words_become_kinds() {
        let kind = |text| match read_error(&refused("invalid", text)) {
            FileReadError::Unsupported { kind, .. } => kind,
            other => panic!("{other:?}"),
        };
        assert_eq!(kind("file must contain UTF-8 text"), Unsupported::Binary);
        assert_eq!(
            kind("file must be UTF-8 text of at most 1 MB"),
            Unsupported::BinaryOrOversized
        );
        assert_eq!(
            kind("file must be a regular text file of at most 1 MB"),
            Unsupported::Oversized
        );
        assert_eq!(
            kind("file has unsupported special permissions"),
            Unsupported::Other
        );
        assert!(matches!(
            read_error(&refused("not_found", "no such file or directory")),
            FileReadError::Missing(_)
        ));
    }

    #[test]
    fn what_fails_after_the_request_left_is_uncertain() {
        let cut = Error::Refused {
            status: 504,
            code: String::new(),
            text: "gateway timeout".into(),
        };
        assert!(matches!(save_error(&cut), SaveError::Uncertain(_)));
        assert!(matches!(
            save_error(&Error::Decode("missing field".into())),
            SaveError::Uncertain(_)
        ));
        // the server's own refusal, with its code, did not save
        assert!(matches!(
            save_error(&refused("invalid", "not text")),
            SaveError::Refused { .. }
        ));
        // a request that was never made did not save
        assert!(matches!(
            save_error(&Error::Invalid("no route".into())),
            SaveError::Failed(_)
        ));
    }

    #[test]
    fn a_lost_connection_is_uncertain_and_a_conflict_is_not() {
        let io = Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert!(matches!(save_error(&io), SaveError::Uncertain(_)));
        assert!(matches!(
            save_error(&refused("conflict", "file changed")),
            SaveError::Conflict { server: None }
        ));
        assert!(matches!(
            save_error(&refused("saved_uncertain", "could not confirm")),
            SaveError::Unconfirmed(_)
        ));
        assert_eq!(
            save_error(&refused("not_controller", "x")),
            SaveError::NotController
        );
    }

    #[test]
    fn a_refusal_without_the_servers_code_may_hide_a_save() {
        // a proxy's 500 with a body that is not the server's JSON
        for status in [400, 500, 502, 503] {
            let proxy = Error::Refused {
                status,
                code: String::new(),
                text: String::new(),
            };
            assert!(
                matches!(save_error(&proxy), SaveError::Uncertain(_)),
                "{status}"
            );
        }
    }
}
