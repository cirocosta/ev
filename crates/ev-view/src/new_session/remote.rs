//! Asks a Git remote for its default branch, to prefill the repository form.
//! It runs from the viewer's machine with its credentials, never prompts, and
//! gives up quietly: the reader can always type the branch.
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Long enough for a slow remote, short enough to drop a hung one.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The branch that `endpoint`'s HEAD names, if the remote says.
pub(super) fn default_branch(endpoint: &str) -> Option<String> {
    // an endpoint that starts with a dash would read as an option.
    if endpoint.is_empty() || endpoint.starts_with('-') {
        return None;
    }
    let mut child = Command::new("git")
        .args(["-c", "protocol.ext.allow=never", "ls-remote", "--symref"])
        .args([endpoint, "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if start.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut output = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut output).ok()?;
    symref(&output)
}

/// The branch in `ref: refs/heads/BRANCH<TAB>HEAD`.
fn symref(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let (target, name) = line.strip_prefix("ref: ")?.split_once('\t')?;
        let branch = target.strip_prefix("refs/heads/")?;
        (name == "HEAD" && !branch.is_empty()).then(|| branch.to_owned())
    })
}

/// A local repository whose HEAD names `branch`, standing in for a remote.
#[cfg(test)]
pub(super) fn fixture(branch: &str) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "-b", branch][..],
        &["commit", "-q", "--allow-empty", "-m", "first"],
    ] {
        let status = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(temp.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    temp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symref_reads_the_branch_head_names() {
        let output = "ref: refs/heads/trunk\tHEAD\n0123abcd\tHEAD\n";
        assert_eq!(symref(output).as_deref(), Some("trunk"));
        assert_eq!(symref("0123abcd\tHEAD\n"), None);
        assert_eq!(symref("ref: refs/tags/v1\tHEAD\n"), None);
    }

    #[test]
    fn default_branch_asks_the_remote_and_refuses_option_like_endpoints() {
        let temp = fixture("trunk");
        let path = temp.path().to_str().unwrap();
        assert_eq!(default_branch(path).as_deref(), Some("trunk"));
        assert_eq!(default_branch("--upload-pack=true"), None);
        assert_eq!(default_branch(&format!("{path}/missing")), None);
    }
}
