//! The small records: project placement, review drafts, fork intents.
//!
//! - `view-placement.json`: `{"projects":{"PROJECT":"MACHINE"}}`, the
//!   machine last chosen for each project.
//! - `view-reviews/MACHINE-SESSION.json`: `{"comments":[...]}`, the
//!   unsent review comments of one session. `MACHINE` has every character
//!   but ASCII letters, digits, and `-` replaced by `_`. The comments are
//!   opaque here: the card that owns them defines their shape, and this
//!   layer keeps whatever it was given. No comments means no file.
//! - `view-fork-intents/TARGET.json`: a pending fork and its retry
//!   identity, `TARGET` being the new session's id. It is written before
//!   the fork request is sent and removed when the fork settles, so a
//!   crash retries with the same identity instead of forking twice. It is
//!   written at once, not through the debounced recorder. A file that does
//!   not validate is reported and left alone for recovery. The old viewer
//!   also keeps a `TARGET.lock` file there to keep two viewers from
//!   retrying one fork; this version does not create it.
//!
//! Every struct keeps unknown fields in `extra`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::atomic;

/// The machine last chosen for each project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    /// Project key to machine name.
    pub projects: BTreeMap<String, String>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Placement {
    /// The record at `path`, or empty.
    pub fn load(path: &Path) -> Self {
        atomic::read_json(path).unwrap_or_default()
    }
}

/// The unsent review comments of one session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drafts {
    /// The comments, in the shape their owner wrote them.
    pub comments: Vec<Value>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Drafts {
    /// The file of a session's drafts inside `directory`.
    pub fn path(directory: &Path, machine: &str, session: &str) -> PathBuf {
        let machine: String = machine
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        // the session id is a file name too: never a path.
        let session: String = session
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        directory.join(format!("{machine}-{session}.json"))
    }

    /// The drafts at `path`, or none.
    pub fn load(path: &Path) -> Self {
        atomic::read_json(path).unwrap_or_default()
    }
}

/// A pending fork: what to retry, and under which identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForkIntent {
    /// The format version, 1.
    pub version: u32,
    /// The machine of the source session.
    pub machine: String,
    /// The source session.
    pub source: String,
    /// The source's sequence number the fork starts after; at least 1.
    pub seq: u64,
    /// The new session's id: 32 lowercase hexadecimal digits.
    pub target: String,
    /// The input's id, when a first message goes with the fork.
    pub input: Option<String>,
    /// The first message.
    pub prompt: String,
    /// The server confirmed creation before the first input was attempted.
    #[serde(default)]
    pub created: bool,
    /// Creation may have left the viewer, even if its reply was lost.
    #[serde(default = "fork_attempted_default")]
    pub creation_attempted: bool,
    /// The selected source life at fork initiation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_incarnation: Option<String>,
    /// The target life returned by the confirmed fork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<String>,
    /// Attachments of the first message, as the protocol shapes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
    /// Fields this version does not know.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// An operation on a nonblocking question card on its way: written before
/// the request leaves, and sent again exactly after a lost answer, a
/// reconnect or a relaunch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardOperation {
    /// The format version, 1.
    pub version: u32,
    /// The machine of the card's session.
    pub machine: String,
    pub request: ev_protocol::async_question::Request,
}

impl CardOperation {
    pub fn new(machine: &str, request: ev_protocol::async_question::Request) -> Self {
        Self {
            version: 1,
            machine: machine.to_owned(),
            request,
        }
    }

    /// Checks the fields; `Err` names what is wrong.
    pub fn validate(&self) -> Result<(), &'static str> {
        let target = &self.request.target;
        if self.version != 1 {
            Err("unsupported card operation version")
        } else if self.machine.is_empty()
            || !is_id(&target.session)
            || !is_id(&target.question)
            || !is_id(&self.request.operation_id)
        {
            Err("card operation without its session, card or operation id")
        } else {
            Ok(())
        }
    }

    /// The file of this operation inside `directory`: one per card, so a
    /// card never holds two operations at once.
    pub fn path(&self, directory: &Path) -> PathBuf {
        let target = &self.request.target;
        directory.join(format!("{}-{}.json", target.session, target.question))
    }

    /// Writes the operation, durably, before the caller sends it.
    pub fn save(&self, directory: &Path) -> io::Result<()> {
        self.validate().map_err(io::Error::other)?;
        atomic::write_json(&self.path(directory), self)
    }

    /// Removes the operation once the owner answered it.
    pub fn remove(&self, directory: &Path) -> io::Result<()> {
        match std::fs::remove_file(self.path(directory)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Every operation in `directory`; one that does not read or validate
    /// is returned with the reason and left on disk.
    pub fn load_all(directory: &Path) -> Vec<(PathBuf, Result<Self, String>)> {
        atomic::json_files(directory)
            .into_iter()
            .map(|path| {
                let result = atomic::read(&path)
                    .ok_or_else(|| "unreadable".to_owned())
                    .and_then(|bytes| {
                        serde_json::from_slice::<Self>(&bytes).map_err(|e| e.to_string())
                    })
                    .and_then(|op| op.validate().map(|()| op).map_err(str::to_owned));
                (path, result)
            })
            .collect()
    }
}

fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn fork_attempted_default() -> bool {
    true
}

impl ForkIntent {
    /// An intent of version 1.
    pub fn new(
        machine: &str,
        source: &str,
        seq: u64,
        target: &str,
        input: Option<&str>,
        prompt: &str,
    ) -> Self {
        Self {
            version: 1,
            machine: machine.to_owned(),
            source: source.to_owned(),
            seq,
            target: target.to_owned(),
            input: input.map(str::to_owned),
            prompt: prompt.to_owned(),
            created: false,
            creation_attempted: false,
            source_incarnation: None,
            incarnation: None,
            attachments: Vec::new(),
            extra: BTreeMap::new(),
        }
    }

    /// Checks the fields; `Err` names what is wrong.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version != 1 {
            Err("unsupported fork intent version")
        } else if self.source.is_empty() || self.seq == 0 {
            Err("fork intent without a source")
        } else if !is_id(&self.target) {
            Err("fork intent target is not a session id")
        } else if self.input.as_deref().is_some_and(|input| !is_id(input)) {
            Err("fork intent input is not an id")
        } else if self.input.is_none() && (!self.prompt.is_empty() || !self.attachments.is_empty())
        {
            Err("fork intent has a prompt but no input id")
        } else {
            Ok(())
        }
    }

    /// The file of this intent inside `directory`.
    pub fn path(&self, directory: &Path) -> PathBuf {
        directory.join(format!("{}.json", self.target))
    }

    /// Writes the intent, durably, before the caller sends the fork.
    pub fn save(&self, directory: &Path) -> io::Result<()> {
        self.validate().map_err(io::Error::other)?;
        atomic::write_json(&self.path(directory), self)
    }

    /// Removes the intent once the fork has settled.
    pub fn remove(&self, directory: &Path) -> io::Result<()> {
        match std::fs::remove_file(self.path(directory)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Every intent in `directory`; a file that does not read or validate
    /// is returned with the reason and left on disk for recovery.
    pub fn load_all(directory: &Path) -> Vec<(PathBuf, Result<Self, String>)> {
        atomic::json_files(directory)
            .into_iter()
            .map(|path| {
                let result = atomic::read(&path)
                    .ok_or_else(|| "unreadable".to_owned())
                    .and_then(|bytes| {
                        serde_json::from_slice::<Self>(&bytes).map_err(|e| e.to_string())
                    })
                    .and_then(|intent| intent.validate().map(|()| intent).map_err(str::to_owned));
                (path, result)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const INPUT: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn placement_reads_the_old_file_and_keeps_extras() {
        let placement: Placement =
            serde_json::from_str(r#"{"projects":{"p1":"mac"},"x":[1]}"#).unwrap();
        assert_eq!(placement.projects["p1"], "mac");
        let written = serde_json::to_value(&placement).unwrap();
        assert_eq!(
            written,
            serde_json::json!({"projects":{"p1":"mac"},"x":[1]})
        );
        assert_eq!(
            serde_json::from_str::<Placement>("{}").unwrap(),
            Placement::default()
        );
    }

    #[test]
    fn draft_paths_cannot_leave_their_directory() {
        let dir = Path::new("/s/view-reviews");
        assert_eq!(
            Drafts::path(dir, "mac.local", "abc"),
            Path::new("/s/view-reviews/mac_local-abc.json")
        );
        let hostile = Drafts::path(dir, "../..", "../x/y");
        assert_eq!(hostile.parent(), Some(dir));
        assert_eq!(hostile.file_name().unwrap(), "_____-___x_y.json");
    }

    #[test]
    fn drafts_keep_comments_verbatim() {
        let text =
            r#"{"comments":[{"entry":1,"item":2,"text":"fix","big":18446744073709551615}],"v":3}"#;
        let drafts: Drafts = serde_json::from_str(text).unwrap();
        let written = serde_json::to_value(&drafts).unwrap();
        assert_eq!(written["comments"][0]["text"], "fix");
        assert_eq!(
            written["comments"][0]["big"].to_string(),
            "18446744073709551615"
        );
        assert_eq!(written["v"], 3);
        assert_eq!(
            Drafts::load(Path::new("/definitely/missing.json")),
            Drafts::default()
        );
    }

    #[test]
    fn fork_intents_validate() {
        let good = ForkIntent::new("mac", "src", 4, ID, Some(INPUT), "hello");
        assert_eq!(good.validate(), Ok(()));
        let bad = |change: fn(&mut ForkIntent)| {
            let mut intent = good.clone();
            change(&mut intent);
            intent.validate().is_err()
        };
        assert!(bad(|i| i.version = 2));
        assert!(bad(|i| i.source.clear()));
        assert!(bad(|i| i.seq = 0));
        assert!(bad(|i| i.target = "short".into()));
        assert!(bad(|i| i.input = Some("short".into())));
        assert!(bad(|i| i.input = None));
        let mut bare = good.clone();
        (bare.input, bare.prompt) = (None, String::new());
        assert_eq!(bare.validate(), Ok(()));
    }

    #[test]
    fn fork_intents_save_durably_load_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("view-fork-intents");
        let intent = ForkIntent::new("mac", "src", 4, ID, Some(INPUT), "hello");
        intent.save(&directory).unwrap();
        let path = intent.path(&directory);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // the file has the old viewer's shape.
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["input"], INPUT);
        assert!(value.get("attachments").is_none());
        std::fs::write(directory.join("junk.json"), "{").unwrap();
        std::fs::write(directory.join(format!("{INPUT}.lock")), "").unwrap();
        let all = ForkIntent::load_all(&directory);
        assert_eq!(all.len(), 2, "lock files are not intents");
        assert!(
            all.iter()
                .any(|(p, r)| p == &path && r.as_ref() == Ok(&intent))
        );
        assert!(
            all.iter()
                .any(|(p, r)| p.ends_with("junk.json") && r.is_err())
        );
        intent.remove(&directory).unwrap();
        intent.remove(&directory).unwrap();
        assert!(!path.exists());
        assert!(
            ForkIntent::new("m", "s", 0, ID, None, "")
                .save(&directory)
                .is_err()
        );
    }
}
