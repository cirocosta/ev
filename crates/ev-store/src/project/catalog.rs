use crate::{Error, Result, fs, hex, invalid};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub type Definitions = BTreeMap<String, Definition>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub repository: String,
    pub base_branch: String,
}

impl Definition {
    pub fn validate(&self, alias: &str) -> Result<()> {
        if !valid_alias(alias) {
            return Err(invalid(
                "project alias must be 1-64 ASCII letters, digits, dots, underscores or dashes, starting with a letter or digit",
            ));
        }
        self.validate_source()
    }

    /// Validate an explicit Git acquisition target without a catalog alias.
    pub fn validate_source(&self) -> Result<()> {
        if self.repository.len() > 8192 || self.base_branch.len() > 1024 {
            return Err(invalid(
                "project repository or branch exceeds its size limit",
            ));
        }
        if !valid_endpoint(&self.repository) {
            return Err(invalid(
                "project repository must be a credential-free HTTPS, SSH, or absolute local endpoint",
            ));
        }
        if !valid_branch(&self.base_branch) {
            return Err(invalid(
                "project base_branch must be a remote branch name, not a revision or refs/ path",
            ));
        }
        Ok(())
    }

    pub fn check_local(&self) -> Result<()> {
        let local = if let Some(path) = self.repository.strip_prefix("file://") {
            // file:///a%20b names "/a b".
            Some(
                url::Url::parse(&self.repository)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    .unwrap_or_else(|| PathBuf::from(path)),
            )
        } else if Path::new(&self.repository).is_absolute() {
            Some(PathBuf::from(&self.repository))
        } else {
            None
        };
        if let Some(path) = local
            && !path.join(".git").exists()
            && !path.join("HEAD").exists()
        {
            return Err(invalid(format!(
                "no Git repository at {} on this machine; check the path",
                path.display()
            )));
        }
        Ok(())
    }

    pub fn identity(&self) -> String {
        normalize_repository(&self.repository)
    }
    pub fn endpoint_hash(&self) -> String {
        hex(&Sha256::digest(self.repository.as_bytes()))
    }
}

pub fn valid_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 64
        && alias.as_bytes()[0].is_ascii_alphanumeric()
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // git ref rules are case-sensitive.
pub fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch != "@"
        && !branch.starts_with('-')
        && !branch.starts_with("refs/")
        && !branch
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        && !branch.contains("..")
        && !branch.contains("@{")
        && !branch.ends_with('.')
        && branch
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub fn valid_endpoint(endpoint: &str) -> bool {
    if endpoint.is_empty() || endpoint.starts_with('-') || endpoint.chars().any(char::is_control) {
        return false;
    }
    // local directories may have spaces in their names; remote ones may not.
    if Path::new(endpoint).is_absolute() {
        return true;
    }
    if endpoint.chars().any(char::is_whitespace) {
        return false;
    }
    if !endpoint.contains("://") {
        let Some((host, path)) = endpoint.split_once(':') else {
            return false;
        };
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        return !host.is_empty()
            && host.as_bytes()[0].is_ascii_alphanumeric()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
            && !path.is_empty()
            && !path.contains(':')
            && endpoint.split_once('@').is_none_or(|(user, _)| {
                !user.is_empty()
                    && user
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            });
    }
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    if url.query().is_some() || url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "file" => {
            url.host_str().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && Path::new(url.path()).is_absolute()
        }
        "https" | "ssh" => {
            url.host_str()
                .is_some_and(|host| !host.is_empty() && !host.starts_with('-'))
                && !url.path().is_empty()
                && url.path() != "/"
                && url.password().is_none()
                && (url.scheme() == "ssh" || url.username().is_empty())
        }
        _ => false,
    }
}

pub fn normalize_repository(endpoint: &str) -> String {
    let trimmed = endpoint
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let pair = if let Some((_, rest)) = trimmed.split_once("://") {
        Some(rest.split_once('/').unwrap_or((rest, "")))
    } else {
        trimmed
            .split_once(':')
            .filter(|(host, _)| !host.is_empty() && !host.contains('/'))
    };
    let Some((host, path)) = pair else {
        return trimmed.to_owned();
    };
    let host = host
        .rsplit_once('@')
        .map_or(host, |(_, host)| host)
        .split(':')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let path = path.trim_matches('/');
    if path.is_empty() {
        host
    } else {
        format!("{host}/{path}")
    }
}

#[derive(Debug, Clone)]
pub struct Catalog {
    path: PathBuf,
}
impl Catalog {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let catalog = Self { path: path.into() };
        catalog.list()?;
        Ok(catalog)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn list(&self) -> Result<Definitions> {
        Ok(self.snapshot()?.1)
    }
    pub fn get(&self, alias: &str) -> Result<Definition> {
        self.list()?
            .remove(alias)
            .ok_or_else(|| Error::NotFound("no such project".into()))
    }
    pub fn put(&self, alias: &str, next: Definition, previous: Option<Definition>) -> Result<()> {
        next.check_local()?;
        self.mutate(alias, Some(next), previous)
    }
    pub fn remove(&self, alias: &str, previous: Definition) -> Result<()> {
        self.mutate(alias, None, Some(previous))
    }
    #[allow(clippy::needless_pass_by_value)] // matches the owned optional next/previous API.
    pub fn mutate(
        &self,
        alias: &str,
        next: Option<Definition>,
        previous: Option<Definition>,
    ) -> Result<()> {
        if next.is_none() && previous.is_none() {
            return Err(invalid("removal requires the previous definition"));
        }
        for definition in [&next, &previous].into_iter().flatten() {
            definition.validate(alias)?;
        }
        let lock_path = self.path.with_file_name(format!(
            "{}.lock",
            self.path
                .file_name()
                .ok_or_else(|| invalid("settings path has no file name"))?
                .to_string_lossy()
        ));
        let lock = fs::open_file(&lock_path, fs::OpenMode::ReadWriteCreate)?;
        lock.lock()?;
        let (mut settings, mut projects) = self.snapshot()?;
        if projects.get(alias) != previous.as_ref() {
            return Err(Error::Conflict(
                "project changed; reload the catalog and retry".into(),
            ));
        }
        match next {
            Some(definition) => {
                projects.insert(alias.into(), definition);
            }
            None => {
                projects.remove(alias);
            }
        }
        settings.insert("projects".into(), serde_json::to_value(projects)?);
        let mut bytes = serde_json::to_vec_pretty(&settings)?;
        bytes.push(b'\n');
        if bytes.len() > 4 << 20 {
            return Err(invalid("settings exceed 4 MiB; reduce the project catalog"));
        }
        fs::replace(&self.path, &bytes)
    }
    fn snapshot(&self) -> Result<(Map<String, Value>, Definitions)> {
        let bytes = match fs::read(&self.path, 4 << 20) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Map::new(), Definitions::new()));
            }
            Err(error) => return Err(error),
        };
        let settings = fs::unique_json(&bytes)?
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("settings must be an object"))?;
        let projects = match settings.get("projects") {
            None => Definitions::new(),
            Some(value) => serde_json::from_value::<Definitions>(value.clone()).map_err(|_| {
                invalid("project definitions require repository and base_branch strings only")
            })?,
        };
        for (alias, definition) in &projects {
            definition.validate(alias)?;
        }
        Ok((settings, projects))
    }
}

#[cfg(test)]
mod local_tests {
    use super::*;

    #[test]
    fn local_repositories_may_have_spaces_and_file_urls_decode() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("my repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let plain = repo.to_str().unwrap().to_owned();
        assert!(valid_endpoint(&plain));
        assert!(!valid_endpoint("git@host:a b"));
        let url = url::Url::from_file_path(&repo).unwrap().to_string();
        assert!(url.contains("%20"), "{url}");
        for repository in [plain, url] {
            let definition = Definition {
                repository,
                base_branch: "main".into(),
            };
            definition.check_local().unwrap();
        }
    }
}
