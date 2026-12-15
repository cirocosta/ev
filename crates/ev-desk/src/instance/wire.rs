//! The handoff protocol: one JSON line each way, versioned.
//!
//! Request line, sent by the second launch:
//!
//! ```json
//! {"v":1,"kind":"open_local","session":"0123456789abcdef0123456789abcdef"}
//! ```
//!
//! `kind` is `activate`, `editor` (a local path and window disposition),
//! `open` (`session` is an id or prefix on any
//! machine), `open_local` (`session` is a full id), `settings`, `review`
//! (`root`), or `monitor` (the machine, checkout root, repository and number
//! of one pull request).
//!
//! Reply line, sent by the owner once it has queued the request for its
//! window:
//!
//! ```json
//! {"v":1,"ok":true}
//! {"v":1,"ok":false,"error":"why"}
//! ```
//!
//! A line is at most [`LIMIT`] bytes. A reader that gets a version it does
//! not know replies with an error and does not act. The socket needs no
//! secret: it lives in a directory only the user can enter and has mode
//! 0600.

use std::io::{self, BufRead, BufReader, Read, Write};

use serde::{Deserialize, Serialize};

use crate::cli::Launch;

/// The protocol version both sides write.
pub const VERSION: u32 = 1;

/// The longest line either side accepts.
pub const LIMIT: u64 = 4096;

/// What a second launch asks the running viewer to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    /// Bring the window to the front.
    Activate,
    /// Open a file or directory on the viewer machine.
    Editor {
        /// The editor target validated by the launching CLI.
        target: crate::local::Open,
    },
    /// Open the session with this id or prefix, on any machine.
    Open {
        /// The id or prefix.
        session: String,
    },
    /// Open the session with this full id on the local server.
    OpenLocal {
        /// The full id.
        session: String,
    },
    /// Open Settings.
    Settings,
    Review {
        root: String,
    },
    /// Bring forward the window that reads one pull request. The fields are
    /// its identity, not a resolution: the window compares all of them.
    Monitor {
        machine: String,
        root: String,
        owner: String,
        name: String,
        number: u64,
    },
}

impl From<Launch> for Request {
    fn from(launch: Launch) -> Self {
        match launch {
            Launch::Activate => Self::Activate,
            Launch::Editor(target) => Self::Editor { target },
            Launch::Cluster(session) => Self::Open { session },
            Launch::Local(session) => Self::OpenLocal { session },
            Launch::Settings => Self::Settings,
            Launch::Review(root) => Self::Review { root },
            Launch::Monitor(target) => {
                let repository = target.expected();
                Self::Monitor {
                    machine: target.machine().to_owned(),
                    root: target.root().to_owned(),
                    owner: repository.owner,
                    name: repository.name,
                    number: target.number(),
                }
            }
        }
    }
}

impl From<Request> for Launch {
    fn from(request: Request) -> Self {
        match request {
            Request::Activate => Self::Activate,
            Request::Editor { target } => Self::Editor(target),
            Request::Open { session } => Self::Cluster(session),
            Request::OpenLocal { session } => Self::Local(session),
            Request::Settings => Self::Settings,
            Request::Review { root } => Self::Review(root),
            Request::Monitor {
                machine,
                root,
                owner,
                name,
                number,
            } => Self::Monitor(crate::monitor::Monitor::from_fields(
                machine, root, owner, name, number,
            )),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Envelope {
    pub v: u32,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Reply {
    pub v: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn ok() -> Self {
        Self {
            v: VERSION,
            ok: true,
            error: None,
        }
    }

    pub fn error(why: impl Into<String>) -> Self {
        Self {
            v: VERSION,
            ok: false,
            error: Some(why.into()),
        }
    }
}

/// Writes `value` and a newline in one write.
pub(super) fn write_line(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    out.write_all(&bytes)?;
    out.flush()
}

/// Reads one line of at most [`LIMIT`] bytes. A close before any byte is
/// `UnexpectedEof`; a longer line is `InvalidData`.
pub(super) fn read_line(input: impl Read) -> io::Result<String> {
    let mut line = Vec::new();
    BufReader::new(input.take(LIMIT + 1)).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if line.last() != Some(&b'\n') {
        let why = if line.len() as u64 > LIMIT {
            "line is too long"
        } else {
            "line is not finished"
        };
        return Err(io::Error::new(io::ErrorKind::InvalidData, why));
    }
    String::from_utf8(line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Parses a request line; `Err` is the text of the reply's error.
pub(super) fn parse_request(line: &str) -> Result<Request, String> {
    let envelope: Envelope =
        serde_json::from_str(line).map_err(|error| format!("bad request: {error}"))?;
    if envelope.v != VERSION {
        return Err(format!(
            "protocol version {} is not supported; this viewer speaks {VERSION}",
            envelope.v
        ));
    }
    if let Request::Editor { target } = &envelope.request
        && !target.valid_path()
    {
        return Err("invalid local editor path".into());
    }
    Ok(envelope.request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_have_a_stable_wire_form() {
        let cases = [
            (Request::Activate, r#"{"v":1,"kind":"activate"}"#),
            (
                Request::Editor {
                    target: crate::local::Open {
                        path: "/tmp/file with spaces.md".into(),
                        kind: crate::local::Kind::File,
                        new_window: false,
                    },
                },
                r#"{"v":1,"kind":"editor","target":{"path":"/tmp/file with spaces.md","kind":"file","new_window":false}}"#,
            ),
            (Request::Settings, r#"{"v":1,"kind":"settings"}"#),
            (
                Request::Open {
                    session: "ab".into(),
                },
                r#"{"v":1,"kind":"open","session":"ab"}"#,
            ),
            (
                Request::OpenLocal {
                    session: "cd".into(),
                },
                r#"{"v":1,"kind":"open_local","session":"cd"}"#,
            ),
            (
                Request::Monitor {
                    machine: "ssh:beta".into(),
                    root: "/srv/ev".into(),
                    owner: "example".into(),
                    name: "ev".into(),
                    number: 42,
                },
                r#"{"v":1,"kind":"monitor","machine":"ssh:beta","root":"/srv/ev","owner":"example","name":"ev","number":42}"#,
            ),
        ];
        for (request, text) in cases {
            let envelope = Envelope {
                v: VERSION,
                request: request.clone(),
            };
            assert_eq!(serde_json::to_string(&envelope).unwrap(), text);
            assert_eq!(parse_request(text), Ok(request));
        }
    }

    #[test]
    fn unknown_versions_and_kinds_are_refused() {
        assert!(
            parse_request(r#"{"v":2,"kind":"activate"}"#)
                .unwrap_err()
                .contains("version 2")
        );
        assert!(parse_request(r#"{"v":1,"kind":"quit"}"#).is_err());
        assert!(parse_request(r#"{"kind":"activate"}"#).is_err());
        assert!(parse_request("not json").is_err());
    }

    #[test]
    fn lines_are_bounded() {
        assert_eq!(read_line(&b"hi\n"[..]).unwrap(), "hi\n");
        assert_eq!(
            read_line(&b""[..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            read_line(&b"no newline"[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let long = vec![b'x'; 5000];
        assert_eq!(
            read_line(&long[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn launches_convert_both_ways() {
        for launch in [
            Launch::Activate,
            Launch::Settings,
            Launch::Review("/repo".to_owned()),
            Launch::Cluster("a".into()),
            Launch::Local("b".into()),
            Launch::Monitor(
                crate::monitor::Monitor::new("ssh:beta", "/srv/ev", "example/ev", 42)
                    .expect("target"),
            ),
        ] {
            assert_eq!(Launch::from(Request::from(launch.clone())), launch);
        }
    }
}
