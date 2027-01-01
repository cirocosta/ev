//! The exact URLs of the GitHub and Jira items that a session may refer to.

/// Parses a GitHub pull request address into its URL, owner, repository, and number.
/// Tabs such as `/files`, queries, and fragments are allowed. Only the server
/// can decide whether the host and repository are authorized.
#[must_use]
pub fn github_pull_url(raw: &str) -> Option<(url::Url, String, String, u64)> {
    let raw = raw.trim();
    raw.strip_prefix("https://")?;
    let url = url::Url::parse(raw).ok()?;
    let mut parts = url.path_segments()?;
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next()? != "pull" || !valid_github_segment(owner) || !valid_github_segment(name) {
        return None;
    }
    let number = parts.next()?.parse().ok().filter(|n| *n > 0)?;
    let (owner, name) = (owner.to_owned(), name.to_owned());
    Some((url, owner, name, number))
}

/// Parses a bounded address that is only a scheme, a host and a path, and
/// returns its path as written. HTTPS is required except on a loopback IP.
fn exact_url(raw: &str) -> Option<(url::Url, &str)> {
    let (scheme, address) = raw.split_once("://")?;
    let (authority, path) = address.split_once('/')?;
    if raw.len() > 2048
        || authority.is_empty()
        || authority.contains(['@', '\\', '%'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let loopback = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(_) => false,
    };
    ((scheme == "https" || (scheme == "http" && loopback))
        && url.path().strip_prefix('/') == Some(path)
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some((url, path))
}

/// Parses a credential-free GitHub issue address, with an exact issue
/// path. HTTP is allowed only for loopback IPs used by test servers.
#[must_use]
pub fn github_issue_url(raw: &str) -> Option<(url::Url, String, String, u64)> {
    let (url, path) = exact_url(raw)?;
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next()? != "issues" || !valid_github_segment(owner) || !valid_github_segment(name) {
        return None;
    }
    let number = parts.next()?;
    if parts.next().is_some() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = number.parse().ok().filter(|n| *n > 0)?;
    Some((url, owner.to_owned(), name.to_owned(), number))
}

/// A GitHub owner or repository name.
#[must_use]
pub fn valid_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 100
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Parses an exact browse path and returns the URL and its validated issue key.
/// HTTP is allowed only for loopback IPs, as in the Jira service configuration.
#[must_use]
pub fn jira_issue_url(raw: &str) -> Option<(url::Url, &str)> {
    let (url, path) = exact_url(raw)?;
    let key = path.strip_prefix("browse/")?;
    valid_jira_issue_key(key).then_some((url, key))
}

#[must_use]
pub fn valid_jira_issue_key(key: &str) -> bool {
    key.len() <= 64
        && key.split_once('-').is_some_and(|(project, issue)| {
            project.starts_with(|c: char| c.is_ascii_alphabetic())
                && project
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !issue.is_empty()
                && issue.bytes().all(|b| b.is_ascii_digit())
        })
}
