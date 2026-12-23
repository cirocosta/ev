//! Per-call native session coordination policy, independent of permission mode.
use crate::{ErrorCode, Result, SessionError};
use serde::Deserialize;
use std::{fs::OpenOptions, io::Read, path::Path};

/// Bound the whole settings snapshot, including unrelated settings.
const MAX_SETTINGS_BYTES: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    #[default]
    Allow,
    Ask,
    Deny,
}

impl Mode {
    pub(super) fn check(self, field: &str) -> Result<bool> {
        match self {
            Self::Allow => Ok(false),
            Self::Ask => Ok(true),
            Self::Deny => Err(SessionError::new(
                ErrorCode::Forbidden,
                format!("cross-session access denied by approvals.sessions.{field}"),
            )),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Sessions {
    pub list_machine: Mode,
    pub read_outside_tree: Mode,
    pub send_outside_tree: Mode,
    pub update_metadata: Mode,
    pub submit_input: Mode,
    pub archive: Mode,
}

pub(crate) fn allow_delegated_archive(directory: &Path) -> Result<()> {
    let policy = Sessions::load(directory)?;
    policy.read_outside_tree.check("read_outside_tree")?;
    policy.archive.check("archive")?;
    Ok(())
}

pub(crate) fn allow_delegated_submit(directory: &Path) -> Result<()> {
    let policy = Sessions::load(directory)?;
    policy.read_outside_tree.check("read_outside_tree")?;
    policy.send_outside_tree.check("send_outside_tree")?;
    policy.submit_input.check("submit_input")?;
    Ok(())
}

/// Required approval of each exact batch is independent of these policy gates.
pub(crate) fn allow_delegated_metadata(directory: &Path) -> Result<()> {
    let policy = Sessions::load(directory)?;
    policy.read_outside_tree.check("read_outside_tree")?;
    policy.update_metadata.check("update_metadata")?;
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Approvals {
    #[serde(deserialize_with = "object")]
    sessions: Sessions,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    #[serde(deserialize_with = "object")]
    approvals: Approvals,
}

// serde's derived struct visitor also accepts arrays; policy objects must not.
fn object<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a settings object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            map: A,
        ) -> std::result::Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Object(std::marker::PhantomData))
}

fn parse(bytes: &[u8]) -> serde_json::Result<Settings> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let settings = object(&mut deserializer)?;
    deserializer.end()?;
    Ok(settings)
}

impl Sessions {
    pub(super) fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("settings.json");
        let invalid = |error: String| {
            SessionError::new(
                ErrorCode::Forbidden,
                format!(
                    "cannot load session approvals from {}: {error}",
                    path.display()
                ),
            )
        };
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // bound opening too: a FIFO must not wait for a writer.
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(invalid(error.to_string())),
        };
        if !file
            .metadata()
            .map_err(|error| invalid(error.to_string()))?
            .is_file()
        {
            return Err(invalid("settings must be a regular file".into()));
        }
        let mut bytes = Vec::new();
        file.take(MAX_SETTINGS_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| invalid(error.to_string()))?;
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            return Err(invalid(format!(
                "settings exceed {MAX_SETTINGS_BYTES} bytes"
            )));
        }
        parse(&bytes)
            .map(|settings| settings.approvals.sessions)
            .map_err(|error| invalid(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_defaults_and_strict_session_fields() {
        for input in [
            "{}",
            r#"{"other":null}"#,
            r#"{"approvals":{"other":42}}"#,
            r#"{"approvals":{"sessions":{}}}"#,
        ] {
            let settings: Settings = parse(input.as_bytes()).unwrap();
            assert_eq!(settings.approvals.sessions.list_machine, Mode::Allow);
            assert_eq!(settings.approvals.sessions.read_outside_tree, Mode::Allow);
            assert_eq!(settings.approvals.sessions.send_outside_tree, Mode::Allow);
        }
        for input in [
            "null",
            "[]",
            r#"{"approvals":null}"#,
            r#"{"approvals":[]}"#,
            r#"{"approvals":{"sessions":[]}}"#,
            r#"{"approvals":{"sessions":{"list_machine":null,"list_machine":"allow"}}}"#,
            "{} {}",
            r#"{"approvals":{"sessions":null}}"#,
            r#"{"approvals":{"sessions":{"typo":"allow"}}}"#,
            r#"{"approvals":{"sessions":{"list_machine":null}}}"#,
            r#"{"approvals":{"sessions":{"list_machine":"ALLOW"}}}"#,
            r#"{"approvals":{"sessions":{"read_outside_tree":false}}}"#,
            r#"{"approvals":{"sessions":{"send_outside_tree":"invalid"}}}"#,
        ] {
            assert!(parse(input.as_bytes()).is_err(), "{input}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn fifo_settings_fail_without_waiting_for_a_writer() {
        use std::{
            io::Write, os::unix::fs::OpenOptionsExt, process::Command, sync::mpsc, thread,
            time::Duration,
        };

        let root = std::env::temp_dir().join(format!("ev-policy-fifo-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("settings.json");
        assert!(
            Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let (send, receive) = mpsc::channel();
        let directory = root.clone();
        let worker = thread::spawn(move || send.send(Sessions::load(&directory)).unwrap());
        let completed = receive.recv_timeout(Duration::from_secs(1));
        if completed.is_err() {
            // keep a reader alive so cleanup cannot wait for a delayed worker.
            let _reader = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
                .unwrap();
            let mut writer = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
                .unwrap();
            writer.write_all(b"{}").unwrap();
        }
        worker.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let result = completed.expect("settings loader blocked on a FIFO");
        assert!(result.unwrap_err().to_string().contains("regular file"));
    }

    #[test]
    fn bounded_file_and_io_errors_fail_closed() {
        let root = std::env::temp_dir().join(format!("ev-policy-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        assert_eq!(Sessions::load(&root).unwrap().list_machine, Mode::Allow);
        let path = root.join("settings.json");
        let mut exact =
            br#"{"approvals":{"sessions":{"list_machine":"ask","send_outside_tree":"deny"}}}"#
                .to_vec();
        exact.resize(usize::try_from(MAX_SETTINGS_BYTES).unwrap(), b' ');
        std::fs::write(&path, exact).unwrap();
        let policy = Sessions::load(&root).unwrap();
        assert_eq!(policy.list_machine, Mode::Ask);
        assert_eq!(policy.read_outside_tree, Mode::Allow);
        assert_eq!(policy.send_outside_tree, Mode::Deny);
        std::fs::write(&path, [0xff]).unwrap();
        assert!(Sessions::load(&root).is_err());
        std::fs::write(&path, b"{").unwrap();
        assert!(Sessions::load(&root).is_err());
        std::fs::write(
            &path,
            vec![b' '; usize::try_from(MAX_SETTINGS_BYTES).unwrap() + 1],
        )
        .unwrap();
        assert!(
            Sessions::load(&root)
                .unwrap_err()
                .to_string()
                .contains("exceed")
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(Sessions::load(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
