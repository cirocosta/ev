//! Private saved remote profiles, compatible with the existing remotes.json.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Client, Error, new_input_id};

/// A saved endpoint. Debug output deliberately omits its bearer credential.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    pub url: String,
    #[serde(default)]
    pub token: String,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profiles {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    #[serde(default)]
    pub remotes: BTreeMap<String, Remote>,
}

impl Profiles {
    pub fn load(path: &Path) -> Result<Self, Error> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        if !file.metadata()?.is_file() {
            return Err(Error::Invalid(
                "remote profiles must be a regular file".into(),
            ));
        }
        let mut data = Vec::new();
        file.take((1 << 20) + 1).read_to_end(&mut data)?;
        if data.len() > 1 << 20 {
            return Err(Error::Invalid("remote profiles exceed 1 MiB".into()));
        }
        // only the position: serde_json's message can quote a token.
        let profiles: Self = serde_json::from_slice(&data).map_err(|error| {
            Error::Invalid(format!(
                "{}: invalid remote profiles at line {} column {}",
                path.display(),
                error.line(),
                error.column()
            ))
        })?;
        for remote in profiles.remotes.values() {
            Client::remote(&remote.url, &remote.token, "validate")?;
        }
        Ok(profiles)
    }

    /// Replaces the file atomically with private permissions and durable bytes.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let temporary = parent.join(format!(".remotes-{}.tmp", new_input_id()));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            let mut bytes = serde_json::to_vec_pretty(self)
                .map_err(|_| Error::Invalid("cannot encode remote profiles".into()))?;
            bytes.push(b'\n');
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if temporary.exists() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    pub fn set(&mut self, name: &str, remote: Remote, make_default: bool) -> Result<(), Error> {
        if name.is_empty() || name == "local" || name.chars().any(char::is_whitespace) {
            return Err(Error::Invalid(
                "remote name must be nonempty, contain no whitespace, and differ from local".into(),
            ));
        }
        // --remote reads vm:DIR as a VM's state directory, never as a name.
        if name.starts_with("vm:") {
            return Err(Error::Invalid(
                "remote name must not start with vm:, which --remote reads as a VM state directory"
                    .into(),
            ));
        }
        Client::remote(&remote.url, &remote.token, "validate")?;
        self.remotes.insert(name.to_owned(), remote);
        if make_default || self.default.is_empty() {
            name.clone_into(&mut self.default);
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<(), Error> {
        if self.remotes.remove(name).is_none() {
            return Err(Error::Invalid(format!("no remote {name:?}")));
        }
        if self.default == name {
            self.default.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_damaged_file_is_named_and_keeps_its_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.json");
        // a token where a remote belongs: serde_json's message quotes it.
        for body in [r#"{"remotes":{"a":"SECRET-TOKEN"}}"#, "{bad"] {
            fs::write(&path, body).unwrap();
            let message = Profiles::load(&path).unwrap_err().to_string();
            assert!(message.contains(&*path.to_string_lossy()), "{message}");
            assert!(message.contains("invalid remote profiles"), "{message}");
            assert!(!message.contains("SECRET"), "{message}");
            assert!(!message.contains("unexpected response"), "{message}");
        }
    }

    #[test]
    fn a_name_remote_cannot_select_is_refused() {
        let remote = || Remote {
            url: "https://example.com".into(),
            token: "t".into(),
        };
        let mut profiles = Profiles::default();
        let error = profiles.set("vm:foo", remote(), false).unwrap_err();
        assert!(error.to_string().contains("vm:"), "{error}");
        assert!(profiles.remotes.is_empty());
        // `default` stays: it is selectable while it is the default.
        profiles.set("default", remote(), true).unwrap();
    }
    #[test]
    fn profiles_replace_credentials_privately_without_debug_leak() {
        let dir = std::env::temp_dir().join(format!("ev-remote-test-{}", new_input_id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("remotes.json");
        let mut profiles = Profiles::default();
        profiles
            .set(
                "test",
                Remote {
                    url: "https://example.com".into(),
                    token: "private-token".into(),
                },
                true,
            )
            .unwrap();
        assert!(!format!("{profiles:?}").contains("private-token"));
        profiles.save(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(Profiles::load(&path).unwrap(), profiles);
        profiles.remove("test").unwrap();
        assert_eq!(profiles.default, "");
        fs::remove_dir_all(dir).unwrap();
    }
}
