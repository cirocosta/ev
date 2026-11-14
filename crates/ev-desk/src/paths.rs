//! Where the viewer's files live, and the environment overrides, read
//! once.
//!
//! Contract: [`Env::from_process`] reads the process environment one time
//! and every later question is answered from the value. Nothing here
//! changes the working directory, the environment, or the umask.
//!
//! Layout (the same as `ev` and the old `ev-view` use, so both find each
//! other's files):
//!
//! | Variable | Default | Names |
//! | --- | --- | --- |
//! | `EV_STATE` | `~/.local/state/ev` | the server socket `ev.sock`, the records, `logs/` |
//! | `EV_HOME` | `~/.ev` | `settings.json` |
//! | `CODEX_HOME` | `~/.codex` | only part of the instance identity |
//!
//! An empty value counts as unset and a relative one is made absolute
//! against the working directory at the time of the read.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// Why the environment cannot name the viewer's files.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// `HOME` is unset and a default needs it.
    NoHome,
    /// A relative path needs the working directory, which is gone.
    NoCwd(String),
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHome => out.write_str("HOME is required to locate ev files"),
            Self::NoCwd(why) => write!(out, "cannot resolve a relative path: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The appearance `EV_VIEW_THEME` forces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// The light palette.
    Light,
    /// The dark palette.
    Dark,
}

/// How trace lines print on stderr.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Print {
    /// One text line a second.
    Text,
    /// One JSON object per line.
    Json,
}

/// What `EV_VIEW_TRACE` turns on: a comma-separated list of `json`,
/// `signpost`, `chrome:PATH`, `presentations`, or any other word for text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    /// The stderr format, when one was asked for.
    pub print: Option<Print>,
    /// Emit `os_signpost` intervals.
    pub signpost: bool,
    /// Write a Chrome trace event file here.
    pub chrome: Option<PathBuf>,
    /// Record presentation details (only with `chrome`).
    pub presentations: bool,
}

impl Trace {
    /// Parses the variable's value; an empty value turns nothing on.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut trace = Self::default();
        let mut any = false;
        for word in spec.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            any = true;
            if word == "signpost" {
                trace.signpost = true;
            } else if let Some(path) = word.strip_prefix("chrome:") {
                trace.chrome = Some(PathBuf::from(path));
            } else if word == "presentations" {
                trace.presentations = true;
            } else if word == "json" {
                trace.print = Some(Print::Json);
            } else {
                trace.print = Some(Print::Text);
            }
        }
        any.then_some(trace)
    }
}

/// The environment the viewer cares about, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Env {
    /// `HOME`.
    pub home: PathBuf,
    /// `EV_STATE`, absolute.
    pub state: PathBuf,
    /// `EV_HOME`, absolute.
    pub config: PathBuf,
    /// `CODEX_HOME`, absolute.
    pub codex: PathBuf,
    /// `EV_VIEW_THEME`.
    pub theme: Option<Theme>,
    /// `EV_VIEW_SOUNDS`; anything but `0` leaves sounds on.
    pub sounds: bool,
    /// `EV_VIEW_DICTATION`; anything but `0` leaves the key tap on.
    pub dictation: bool,
    /// `EV_VIEW_TRACE`.
    pub trace: Option<Trace>,
}

impl Env {
    /// Reads the process environment and working directory, once.
    pub fn from_process() -> Result<Self, Error> {
        let map = std::env::vars_os().collect();
        Self::from_map(&map, || {
            std::env::current_dir().map_err(|error| error.to_string())
        })
    }

    /// Builds the value from an explicit map; `cwd` runs only when a
    /// relative path needs it.
    pub fn from_map(
        map: &HashMap<OsString, OsString>,
        cwd: impl Fn() -> Result<PathBuf, String>,
    ) -> Result<Self, Error> {
        let get = |key: &str| map.get(std::ffi::OsStr::new(key)).filter(|v| !v.is_empty());
        let home = get("HOME").map(PathBuf::from).ok_or(Error::NoHome)?;
        let place = |key: &str, default: &str| -> Result<PathBuf, Error> {
            let path = get(key).map_or_else(|| home.join(default), PathBuf::from);
            if path.is_absolute() {
                Ok(path)
            } else {
                Ok(cwd().map_err(Error::NoCwd)?.join(path))
            }
        };
        let text = |key: &str| get(key).and_then(|v| v.to_str());
        Ok(Self {
            state: place("EV_STATE", ".local/state/ev")?,
            config: place("EV_HOME", ".ev")?,
            codex: place("CODEX_HOME", ".codex")?,
            theme: match text("EV_VIEW_THEME") {
                Some("dark") => Some(Theme::Dark),
                Some("light") => Some(Theme::Light),
                _ => None,
            },
            sounds: text("EV_VIEW_SOUNDS") != Some("0"),
            dictation: text("EV_VIEW_DICTATION") != Some("0"),
            trace: text("EV_VIEW_TRACE").and_then(Trace::parse),
            home,
        })
    }

    /// The files this environment names.
    pub fn paths(&self) -> Paths {
        Paths {
            state: self.state.clone(),
            socket: self.state.join("ev.sock"),
            settings: self.config.join("settings.json"),
        }
    }
}

/// The viewer's files, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// `$EV_STATE`.
    pub state: PathBuf,
    /// The server's socket, `$EV_STATE/ev.sock`.
    pub socket: PathBuf,
    /// `$EV_HOME/settings.json`.
    pub settings: PathBuf,
}

impl Paths {
    /// `$EV_STATE/logs`.
    pub fn logs(&self) -> PathBuf {
        self.state.join("logs")
    }

    /// The panic log, `$EV_STATE/logs/view.log`; `ev view` appends the
    /// viewer's stderr to the same file.
    pub fn panic_log(&self) -> PathBuf {
        self.logs().join("view.log")
    }

    /// A record of the viewer beside the server's socket, such as
    /// `view-seen.json`.
    pub fn record(&self, name: impl AsRef<Path>) -> PathBuf {
        self.state.join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Result<Env, Error> {
        let map = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        Env::from_map(&map, || Ok(PathBuf::from("/work")))
    }

    #[test]
    fn defaults_come_from_home() {
        let env = env(&[("HOME", "/h")]).unwrap();
        assert_eq!(env.state, Path::new("/h/.local/state/ev"));
        assert_eq!(env.config, Path::new("/h/.ev"));
        assert_eq!(env.codex, Path::new("/h/.codex"));
        let paths = env.paths();
        assert_eq!(paths.socket, Path::new("/h/.local/state/ev/ev.sock"));
        assert_eq!(paths.settings, Path::new("/h/.ev/settings.json"));
        assert_eq!(
            paths.panic_log(),
            Path::new("/h/.local/state/ev/logs/view.log")
        );
        assert_eq!(
            paths.record("view-seen.json"),
            Path::new("/h/.local/state/ev/view-seen.json")
        );
        assert!(env.sounds && env.dictation);
        assert_eq!((env.theme, env.trace), (None, None));
    }

    #[test]
    fn overrides_win_and_empty_is_unset() {
        let env = env(&[
            ("HOME", "/h"),
            ("EV_STATE", "/s"),
            ("EV_HOME", ""),
            ("CODEX_HOME", "rel/codex"),
        ])
        .unwrap();
        assert_eq!(env.state, Path::new("/s"));
        assert_eq!(env.config, Path::new("/h/.ev"));
        assert_eq!(env.codex, Path::new("/work/rel/codex"));
    }

    #[test]
    fn missing_home_is_an_error_even_with_overrides() {
        assert_eq!(env(&[("EV_STATE", "/s")]), Err(Error::NoHome));
        assert_eq!(env(&[("HOME", "")]), Err(Error::NoHome));
    }

    #[test]
    fn a_gone_cwd_fails_only_for_relative_paths() {
        let map: HashMap<OsString, OsString> = [("HOME", "/h"), ("EV_STATE", "rel")]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let gone = || Err("gone".to_owned());
        assert_eq!(Env::from_map(&map, gone), Err(Error::NoCwd("gone".into())));
        let absolute: HashMap<OsString, OsString> =
            [("HOME".into(), "/h".into())].into_iter().collect();
        assert!(Env::from_map(&absolute, gone).is_ok());
    }

    #[test]
    fn theme_sounds_and_dictation() {
        let at = |key, value| env(&[("HOME", "/h"), (key, value)]).unwrap();
        assert_eq!(at("EV_VIEW_THEME", "dark").theme, Some(Theme::Dark));
        assert_eq!(at("EV_VIEW_THEME", "light").theme, Some(Theme::Light));
        assert_eq!(at("EV_VIEW_THEME", "sepia").theme, None);
        assert!(!at("EV_VIEW_SOUNDS", "0").sounds);
        assert!(at("EV_VIEW_SOUNDS", "1").sounds);
        assert!(!at("EV_VIEW_DICTATION", "0").dictation);
    }

    #[test]
    fn trace_lists() {
        assert_eq!(Trace::parse(""), None);
        assert_eq!(Trace::parse(" , "), None);
        assert_eq!(
            Trace::parse("1"),
            Some(Trace {
                print: Some(Print::Text),
                ..Trace::default()
            })
        );
        assert_eq!(
            Trace::parse("json, signpost,chrome:/tmp/t.json,presentations"),
            Some(Trace {
                print: Some(Print::Json),
                signpost: true,
                chrome: Some("/tmp/t.json".into()),
                presentations: true,
            })
        );
        // the last format word wins, as it did in the old viewer.
        assert_eq!(Trace::parse("json,yes").unwrap().print, Some(Print::Text));
        assert_eq!(Trace::parse("signpost").unwrap().print, None);
    }
}
