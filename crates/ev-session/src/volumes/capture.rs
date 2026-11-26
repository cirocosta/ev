use crate::{ErrorCode, Manager, Result, SessionError, error::dirty_as_conflict, github, jira};
use ev_protocol::VolumeInput;
use ev_store::volume::{Spec, Stage, Volume, Volumes};
use rustix::fs::{Dir, Mode, OFlags, open, openat};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;
use tokio_util::sync::CancellationToken;

pub(super) const ISSUE_FILE: &str = "issue.json";
// The pretty-printed capture can exceed the upstream response size.
pub(super) const MAX_ISSUE_CAPTURE: u64 = 8 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IssueSource {
    Jira,
    GitHub,
}

impl IssueSource {
    /// The journal's typed input field.
    pub(super) fn field(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::GitHub => "github_issue",
        }
    }

    fn resource(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::GitHub => "github-issue",
        }
    }

    fn for_resource(resource: &str) -> Option<Self> {
        match resource {
            "jira" => Some(Self::Jira),
            "github-issue" => Some(Self::GitHub),
            _ => None,
        }
    }

    pub(super) fn for_volume(volume: &Volume) -> Option<Self> {
        Self::for_resource(volume.labels.get("resource")?)
    }

    pub(super) fn for_input(input: &VolumeInput) -> Option<Self> {
        if !input.jira.is_empty() {
            Some(Self::Jira)
        } else if !input.github_issue.is_empty() {
            Some(Self::GitHub)
        } else {
            None
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Jira => "Jira",
            Self::GitHub => "GitHub issue",
        }
    }
}

impl Manager {
    pub(super) fn resolve_jira(
        &self,
        input: &VolumeInput,
        volumes: &Volumes,
        cancellation: &CancellationToken,
    ) -> Result<VolumeInput> {
        let (jira, bytes) = run_source_read(
            async { self.jira().capture(&input.jira).await.map_err(jira_error) },
            cancellation,
        )?;
        if bytes.len() as u64 > MAX_ISSUE_CAPTURE {
            return Err(jira_error(jira::Error::Upstream));
        }
        let volume = publish_issue(volumes, IssueSource::Jira, bytes)?;
        Ok(VolumeInput {
            name: input.name.clone(),
            jira,
            volume,
            ..VolumeInput::default()
        })
    }

    pub(super) fn resolve_github_issue(
        service: &github::Service,
        input: &VolumeInput,
        volumes: &Volumes,
        cancellation: &CancellationToken,
    ) -> Result<VolumeInput> {
        let (github_issue, bytes) =
            run_source_read(service.capture_issue(&input.github_issue), cancellation)?;
        if bytes.len() as u64 > MAX_ISSUE_CAPTURE {
            return Err(SessionError::unavailable(
                "the GitHub issue capture is too large",
            ));
        }
        let volume = publish_issue(volumes, IssueSource::GitHub, bytes)?;
        Ok(VolumeInput {
            name: input.name.clone(),
            github_issue,
            volume,
            ..VolumeInput::default()
        })
    }
}

fn publish_issue(volumes: &Volumes, source: IssueSource, bytes: Vec<u8>) -> Result<String> {
    publish_capture(
        volumes,
        &[(ISSUE_FILE, bytes)],
        BTreeMap::from([("resource".into(), source.resource().into())]),
    )
}

fn jira_error(error: jira::Error) -> SessionError {
    use jira::Error;
    match error {
        Error::InvalidUrl | Error::InvalidKey | Error::InvalidCursor => SessionError::invalid(
            "expected jira:https://SITE/browse/KEY without credentials, query or fragment",
        ),
        Error::WrongOrigin => {
            SessionError::invalid("the Jira input must use the server's configured Jira origin")
        }
        // settings are checked before the session is admitted
        Error::Unconfigured => SessionError::invalid(
            "Jira is not configured; add jira.json to the server's configuration directory",
        ),
        Error::Configuration => {
            SessionError::invalid("check the server's jira.json settings and file permissions")
        }
        Error::Inaccessible => SessionError::new(
            ErrorCode::Forbidden,
            "Jira refused access; check the server's Jira credential and permissions",
        ),
        Error::NotFound => SessionError::new(
            ErrorCode::NotFound,
            "the Jira issue was not found or is not visible to the server's Jira account",
        ),
        Error::Busy | Error::RateLimited | Error::Upstream => SessionError::new(
            ErrorCode::SourceUnavailable,
            match error {
                Error::Busy => "too many Jira reads are in progress; try again shortly",
                Error::RateLimited => "Jira is rate limiting reads; try again later",
                _ => "Jira did not return a usable response",
            },
        ),
    }
}

#[cfg(test)]
#[test]
fn jira_busy_is_a_retryable_source_error() {
    let error = jira_error(jira::Error::Busy);
    assert_eq!(error.code, ErrorCode::SourceUnavailable);
    assert!(error.message.contains("try again"));
}

pub(super) fn run_source_read<T>(
    future: impl std::future::Future<Output = Result<T>>,
    cancellation: &CancellationToken,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            () = cancellation.cancelled() => Err(SessionError::unavailable("volume composition cancelled")),
            result = future => result,
        }
    })
}

/// Publish immutable files under a digest of framed filenames and bytes.
pub(super) fn publish_capture(
    volumes: &Volumes,
    files: &[(&str, Vec<u8>)],
    labels: BTreeMap<String, String>,
) -> Result<String> {
    let spec = Spec {
        handle: capture_digest(files.iter().map(|(name, bytes)| (*name, bytes.as_slice()))),
        labels,
    };
    match volumes.stage(&spec).map_err(dirty_as_conflict)? {
        Stage::Live(volume) => {
            if let Some(source) = spec
                .labels
                .get("resource")
                .and_then(|resource| IssueSource::for_resource(resource))
            {
                // stage released its exclusive lock; pin the live volume again.
                let reader = volumes.reader(&spec.handle).map_err(dirty_as_conflict)?;
                verified_issue_bytes(reader.volume(), &spec.handle, source)?;
                return Ok(spec.handle);
            }
            Ok(volume.handle)
        }
        Stage::Staged(staged) => {
            for (name, bytes) in files {
                fs::write(staged.data().join(name), bytes)?;
            }
            Ok(staged.publish().map_err(dirty_as_conflict)?.handle)
        }
    }
}

fn capture_digest<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(format!("{}:{name}:{}:", name.len(), bytes.len()));
        hash.update(bytes);
    }
    github::hex(&hash.finalize())
}

pub(super) fn verified_issue_bytes(
    volume: &Volume,
    expected: &str,
    source: IssueSource,
) -> Result<Vec<u8>> {
    let invalid = || {
        SessionError::conflict(format!(
            "stored {} capture failed integrity verification",
            source.label()
        ))
    };
    if volume.handle != expected || IssueSource::for_volume(volume) != Some(source) {
        return Err(invalid());
    }
    let bytes = read_issue_bytes(volume).map_err(|_| invalid())?;
    if capture_digest([(ISSUE_FILE, bytes.as_slice())]) != expected {
        return Err(invalid());
    }
    Ok(bytes)
}

fn read_issue_bytes(volume: &Volume) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid issue capture files");
    let directory = open(
        &volume.path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut found = false;
    for entry in Dir::read_from(&directory)? {
        match entry?.file_name().to_bytes() {
            b"." | b".." => {}
            name if name == ISSUE_FILE.as_bytes() && !found => found = true,
            _ => return Err(invalid()),
        }
    }
    if !found {
        return Err(invalid());
    }
    let file = File::from(openat(
        &directory,
        ISSUE_FILE,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_ISSUE_CAPTURE {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_ISSUE_CAPTURE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ISSUE_CAPTURE {
        return Err(invalid());
    }
    Ok(bytes)
}
