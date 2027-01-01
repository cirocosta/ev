//! The volumes and the workspace that a session works in.
use super::{InstructionSource, Skill, github_issue_url, github_pull_url, jira_issue_url};
use serde::{Deserialize, Serialize};

/// A session's own volume and its inputs, every commit resolved before the
/// session was recorded, like a container spec pinned to image digests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionVolume {
    pub handle: String,
    pub request_hash: String,
    /// The sources as they were asked for, when the session was recorded
    /// before they were resolved. `inputs` is then empty until the
    /// `workspace_sources` record.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requested: Vec<VolumeInput>,
    pub inputs: Vec<VolumeInput>,
}

/// Refuse retired ownership rather than projecting it as an ordinary directory.
pub(super) fn refuse_retired<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
    error: &'static str,
) -> Result<(), D::Error> {
    if Option::<serde::de::IgnoredAny>::deserialize(deserializer)?.is_some() {
        return Err(serde::de::Error::custom(error));
    }
    Ok(())
}

pub fn refuse_retired_pod<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    refuse_retired(d, "retired session ownership field: pod")
}

pub fn refuse_retired_workspace<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    refuse_retired(d, "retired session ownership field: workspace")
}

pub fn refuse_retired_discovery<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    refuse_retired(d, "retired session ownership field: discovery")
}

pub(super) fn refuse_retired_workspace_base<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<(), D::Error> {
    refuse_retired(d, "retired workspace event: workspace_base")
}

// A valid volume readiness record never names an old managed checkout.
pub(super) fn refuse_retired_readiness<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<(), D::Error> {
    if !String::deserialize(d)?.is_empty() {
        return Err(serde::de::Error::custom(
            "workspace readiness does not match the session volume",
        ));
    }
    Ok(())
}

/// One input, copied to a named directory below the session volume. Recorded
/// historical inputs may use `.` for the root; new requests must use names.
/// Inputs contain a Git repository at an explicit branch and optional commit, a directory of
/// a volume, or a directory on the server. The server pins Git inputs to their
/// resolved commit before recording the session. Inputs are creation-time copies,
/// never live attachments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VolumeInput {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub commit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub volume: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// An absolute directory on the server, copied when the session starts.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub directory: String,
    /// A GitHub pull request by its web address. The server records it
    /// with the base repository as `repository`, `pull/N` as `branch`,
    /// the head as `commit`, and the volume of its captured discussion.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pull_request: String,
    /// A Jira issue by its browse URL; the recorded input also has the
    /// SHA-256 handle of its capture in `volume`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jira: String,
    /// A GitHub issue by its web address; the recorded input also has the
    /// SHA-256 handle of its capture in `volume`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub github_issue: String,
}

impl VolumeInput {
    /// Parses `NAME=git:ENDPOINT#BRANCH[#COMMIT]`,
    /// `NAME=volume:HANDLE[/PATH]`, `NAME=dir:PATH` or
    /// `NAME=github-pr:URL`, `NAME=github-issue:URL`, or `NAME=jira:https://SITE/browse/KEY`.
    /// A `dir:` path is kept as written; Git's `@`
    /// characters are never treated as separators.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (name, source) = spec.split_once('=').ok_or_else(|| {
            "input needs NAME=git:ENDPOINT#BRANCH[#COMMIT], NAME=volume:HANDLE[/PATH], NAME=dir:PATH, NAME=github-pr:URL, NAME=github-issue:URL or NAME=jira:https://SITE/browse/KEY".to_owned()
        })?;
        let mut input = Self {
            name: name.into(),
            ..Self::default()
        };
        if let Some(url) = source.strip_prefix("jira:") {
            if !valid_input_name(name, false) || jira_issue_url(url).is_none() {
                return Err(
                    "expected NAME=jira:https://SITE/browse/KEY with a valid input name".into(),
                );
            }
            url.clone_into(&mut input.jira);
            return Ok(input);
        }
        if let Some(url) = source.strip_prefix("github-issue:") {
            if !valid_input_name(name, false) || github_issue_url(url).is_none() {
                return Err(
                    "expected NAME=github-issue:https://HOST/OWNER/NAME/issues/NUMBER with a valid input name".into(),
                );
            }
            url.clone_into(&mut input.github_issue);
            return Ok(input);
        }
        if let Some(url) = source.strip_prefix("github-pr:") {
            if input.name.is_empty() || github_pull_url(url).is_none() {
                return Err(format!(
                    "input {spec:?} needs github-pr:https://HOST/OWNER/NAME/pull/NUMBER"
                ));
            }
            url.clone_into(&mut input.pull_request);
            return Ok(input);
        }
        if let Some(directory) = source.strip_prefix("dir:") {
            if input.name.is_empty() || directory.is_empty() {
                return Err(format!("input {spec:?} is incomplete"));
            }
            directory.clone_into(&mut input.directory);
            return Ok(input);
        }
        if let Some(volume) = source.strip_prefix("volume:") {
            let (handle, path) = volume.split_once('/').unwrap_or((volume, ""));
            input.volume = handle.into();
            input.path = path.trim_end_matches('/').into();
        } else if let Some(git) = source.strip_prefix("git:") {
            let mut parts = git.split('#');
            input.repository = parts.next().unwrap_or_default().into();
            input.branch = parts.next().unwrap_or_default().into();
            if let Some(commit) = parts.next() {
                if !crate::is_lower_hex(commit, 40) {
                    return Err(format!(
                        "input {spec:?} needs a full 40-character lowercase hexadecimal Git commit"
                    ));
                }
                input.commit = commit.into();
            }
            if input.repository.is_empty() || input.branch.is_empty() || parts.next().is_some() {
                return Err(format!("input {spec:?} needs git:ENDPOINT#BRANCH[#COMMIT]"));
            }
        } else {
            return Err(
                "input has an unknown source; use git:, volume:, dir:, github-pr:, github-issue: or jira:".into(),
            );
        }
        if input.name.is_empty() || (input.repository.is_empty() && input.volume.is_empty()) {
            return Err(format!("input {spec:?} is incomplete"));
        }
        Ok(input)
    }
}

/// Whether `name` can name a recorded input: historical `.` alone, or one
/// path segment that tools can type without quoting. New admission passes
/// `sole = false` so even a single input occupies a named subdirectory.
pub fn valid_input_name(name: &str, sole: bool) -> bool {
    (name == "." && sole)
        || (!name.is_empty()
            && name.len() <= 64
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
}

/// A volume as the API reports it. `copy_mode` says how files of other
/// volumes were copied in: `reflink` shares extents with them, `copy`
/// duplicated bytes, and `none` means its files were written directly, as in
/// an empty or pulled volume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VolumeInfo {
    pub handle: String,
    pub copy_mode: String,
    pub labels: std::collections::BTreeMap<String, String>,
    pub created: String,
    pub path: String,
}

/// Every source of a session, pinned to the versions it runs with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceSources {
    pub inputs: Vec<VolumeInput>,
}

/// The completed workspace binding and the catalog available to its agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceReady {
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub instruction_sources: Vec<InstructionSource>,
    pub id: String,
    pub path: String,
    #[serde(
        default,
        rename = "branch",
        skip_serializing,
        deserialize_with = "refuse_retired_readiness"
    )]
    pub retired_branch: (),
    #[serde(
        default,
        rename = "commit",
        skip_serializing,
        deserialize_with = "refuse_retired_readiness"
    )]
    pub retired_commit: (),
    #[serde(default)]
    pub skills: Vec<Skill>,
}

/// How far a managed workspace's provisioning has come, as a session
/// listing reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceState {
    pub ready: bool,
    pub error: Option<WorkspaceError>,
}

/// A safe provisioning failure recorded by the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceError {
    pub phase: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}
