use crate::{Result, hex, invalid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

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
        Self::validate_repository(&self.repository)?;
        if self.base_branch.len() > 1024 {
            return Err(invalid("project branch exceeds its size limit"));
        }
        if !valid_branch(&self.base_branch) {
            return Err(invalid(
                "project base_branch must be a remote branch name, not a revision or refs/ path",
            ));
        }
        Ok(())
    }

    /// Validate a repository before asking Git for its default branch.
    pub fn validate_repository(repository: &str) -> Result<()> {
        if repository.len() > 8192 {
            return Err(invalid("project repository exceeds its size limit"));
        }
        if !valid_endpoint(repository) {
            return Err(invalid(
                "project repository must be a credential-free HTTPS, SSH, or absolute local endpoint",
            ));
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

fn valid_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 64
        && alias.as_bytes()[0].is_ascii_alphanumeric()
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // git ref rules are case-sensitive.
fn valid_branch(branch: &str) -> bool {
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

fn valid_endpoint(endpoint: &str) -> bool {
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

#[cfg(test)]
mod local_tests {
    use super::*;

    #[test]
    fn local_repositories_may_have_spaces() {
        assert!(valid_endpoint("/tmp/my repo"));
        assert!(!valid_endpoint("git@host:a b"));
    }
}
