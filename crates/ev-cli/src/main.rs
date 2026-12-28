/// `eprintln!` without its panic: a reader that left stderr must not change
/// what a command does or how it exits.
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod app;
mod args;
mod dictate;
mod help;
mod judge;
mod lisp;
mod login_path;
mod mcp;
mod pair;
mod paths;
mod remote;
mod schedules;
mod selection;
mod show;
mod terminal;
#[cfg(test)]
mod test_http;
mod time;
mod top;
mod turn;
mod view;
mod volumes;

use std::fmt;

// sessions decode, fold, and drop many small JSON values; the system
// allocators (glibc, and musl in static workers) spend much of that time.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const BUILD: &str = env!("EV_BUILD");
const USAGE: &str = include_str!("usage.txt");

type Result<T> = std::result::Result<T, Error>;

/// A helper's failure becomes this process's exit status.
fn child_exit(status: std::process::ExitStatus) -> Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(Error::Child(status.code().unwrap_or(1)))
    }
}

fn current_thread_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[derive(Debug)]
enum Error {
    Help,
    Usage(String),
    Message(String),
    Child(i32),
    /// A failure of a command whose exit status 1 is an answer, as no
    /// is for ev decide.
    Failed(String),
    /// An unattended input that came to no finished turn: the word
    /// `ev ask --json` gives as its status, then what went wrong.
    Turn(String, String),
    Io(std::io::Error),
    Client(ev_client::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help => f.write_str(USAGE),
            Self::Usage(message)
            | Self::Message(message)
            | Self::Failed(message)
            | Self::Turn(_, message) => f.write_str(message),
            Self::Child(code) => write!(f, "exit status {code}"),
            Self::Io(error) => error.fmt(f),
            // a person reading a refusal has no use for its HTTP status.
            Self::Client(ev_client::Error::Refused { text, .. }) if !text.is_empty() => {
                f.write_str(text)
            }
            // a proxy's refusal may have no body; then the status is all there is.
            Self::Client(ev_client::Error::Refused { status, .. }) => write!(f, "HTTP {status}"),
            Self::Client(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl Error {
    fn write_refusal_code(&self) -> Option<&str> {
        match self {
            Self::Client(error) => error.write_refusal_code(),
            _ => None,
        }
    }

    /// A filesystem failure naming what it concerns, as the system's text does not.
    fn at(what: impl fmt::Display, error: impl fmt::Display) -> Self {
        Self::Message(format!("{what}: {error}"))
    }
}

/// `path` as the protocol carries it. A name that is not UTF-8 would be sent
/// as another path, so it is refused by name instead.
fn utf8_path(path: &std::path::Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        Error::Message(format!(
            "{}: ev needs directory names in UTF-8",
            path.display()
        ))
    })
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<ev_client::Error> for Error {
    fn from(error: ev_client::Error) -> Self {
        Self::Client(error)
    }
}
impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        // a write that failed under a serializer keeps its kind, so a
        // closed stdout still exits 0.
        if error.is_io() {
            return Self::Io(error.into());
        }
        Self::Message(error.to_string())
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("__computer-helper")) {
        std::process::exit(i32::from(ev_computer::desktop::linux_worker().is_err()));
    }
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string().map_err(|arg| {
                Error::Usage(format!("argument {:?} is not valid UTF-8", arg.display()))
            })
        })
        .collect::<Result<Vec<_>>>();
    let mut topic = None;
    let result = args.and_then(|args| match app::run(&args) {
        Err(Error::Help) => help::print(&args),
        Err(error @ Error::Usage(_)) => {
            // extra words after --help can become a prompt.
            topic = args
                .into_iter()
                .next()
                .filter(|name| name != "help" && app::COMMANDS.contains(&name.as_str()));
            Err(error)
        }
        result => result,
    });
    let code = match result {
        Ok(()) => 0,
        // std ignores SIGPIPE, so a closed stdout surfaces here instead.
        Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(Error::Usage(message)) => {
            if let Some(topic) = topic {
                say!("ev: {message}\nrun ev --help {topic} for usage");
            } else {
                say!("ev: {message}\nrun ev --help for usage");
            }
            2
        }
        Err(Error::Child(code)) => code,
        Err(Error::Failed(message)) => {
            say!("ev: {message}");
            3
        }
        Err(error) => {
            say!("ev: {error}");
            1
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_is_not_utf8_is_refused_by_name() {
        use std::os::unix::ffi::OsStrExt;
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(b"/tmp/caf\xe9"));
        let error = super::utf8_path(path).unwrap_err().to_string();
        assert!(error.contains("UTF-8"), "{error}");
        assert!(error.starts_with("/tmp/caf"), "{error}");
        assert_eq!(
            super::utf8_path(std::path::Path::new("/tmp/café")).unwrap(),
            "/tmp/café"
        );
    }

    #[test]
    fn a_refusal_with_no_text_still_says_something() {
        let refused = |text: &str| {
            Error::Client(ev_client::Error::Refused {
                status: 502,
                code: String::new(),
                text: text.into(),
                reason: None,
            })
            .to_string()
        };
        assert_eq!(refused("no such session"), "no such session");
        assert_eq!(refused(""), "HTTP 502");
    }
}
