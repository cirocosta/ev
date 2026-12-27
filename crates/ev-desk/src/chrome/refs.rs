//! Inline references in a message: `@` tokens read as they are typed,
//! a strip that says what each means, and the pills a finished one
//! becomes in place in Home's composer, so the sentence stays whole.
//!
//! The grammar of a token, after `@`:
//!
//! ```text
//! [name=]git:URL[#branch[#commit]]   any Git URL: https, ssh, or a path
//! [name=]gh:OWNER/REPO[#branch]      a GitHub repository; OWNER/REPO too
//! [name=]gh-pr:OWNER/REPO#N          a GitHub pull request; OWNER/REPO#N too
//! [name=]jira:URL                   a Jira ticket, by its browse URL
//! ```
//!
//! [`Refs`] holds the pills of one message field and keeps them in step
//! with its text; the field stays the owner's. A pill is one unit for
//! the caret and deletion, and undo turns it back into its token. On
//! Home only plain sources are read ([`is_source_token`]); places and
//! plain words stay the mention picker's.

use std::borrow::Cow;
use std::ops::Range;

use ev_draw::color::{Paint, PaletteIndex};
use ev_host::{Event, Key, KeyState};
use ev_ui::{Align, Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::controls::{Button, Kind as ButtonKind, button, field_edge};
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, height, icon, ink, radius, role, space};

pub(crate) fn tint(slot: u8, alpha: u8) -> Paint {
    Paint::Indexed {
        index: PaletteIndex(slot),
        alpha,
    }
}

fn small_field(ui: &Ui, styles: &Styles) -> TextFieldStyle {
    let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
    field_edge(&mut style);
    style.radius = radius::CONTROL;
    style.padding = Edges::xy(space::S8, space::S4);
    style.text = styles.ui;
    style.placeholder = ink(&styles.ui, role::TEXT_3);
    style
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Kind {
    Git,
    Pull,
    Jira,
}

impl Kind {
    pub(crate) fn icon(self) -> Icon {
        match self {
            Kind::Git => Icon::GitFork,
            Kind::Pull => Icon::GitPullRequest,
            Kind::Jira => Icon::Bookmark,
        }
    }
}

/// the source prefixes in the mention picker's order.
pub(crate) fn source_prefixes() -> impl Iterator<Item = &'static str> {
    ["gh:", "gh-pr:", "jira:", "git:"].into_iter()
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub(crate) kind: Kind,
    /// The folder the session sees it under.
    pub(crate) name: String,
    /// Where it comes from, short.
    pub(crate) detail: String,
    /// The branch of a repository; empty means the remote's default.
    pub(crate) branch: String,
    /// The full hash a repository is pinned to; empty means the branch's
    /// tip when the session starts.
    pub(crate) commit: String,
    /// What a pill says in the text: the repository, `repo#123`, the key.
    pub(crate) label: String,
    /// What the server copies: the Git endpoint, the pull request's or the
    /// ticket's web address. Empty for a place, and for a Jira key whose
    /// site this viewer does not know.
    pub(crate) url: String,
}

impl Source {
    pub(crate) fn new(kind: Kind, name: &str, detail: &str, branch: &str) -> Self {
        Self {
            kind,
            name: name.into(),
            detail: detail.into(),
            branch: branch.into(),
            commit: String::new(),
            label: name.into(),
            url: String::new(),
        }
    }

    fn pinned(self, commit: &str) -> Self {
        Self {
            commit: commit.into(),
            ..self
        }
    }

    fn at(self, url: String) -> Self {
        Self { url, ..self }
    }

    /// The token that brings this source back, without the `@`: the
    /// short GitHub form where it reads back as this source, the address
    /// otherwise (`acme/app#123` is a pull request, not branch 123).
    pub(crate) fn token(&self) -> String {
        let named = |token: String| {
            let read_name = match read(&token) {
                Reading::Ready { source, .. } => source.name,
                _ => String::new(),
            };
            if read_name == self.name {
                token
            } else {
                format!("{}={token}", self.name)
            }
        };
        match self.kind {
            Kind::Git => {
                let pins = match (self.branch.is_empty(), self.commit.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => format!("#{}", self.branch),
                    _ => format!("#{}#{}", self.branch, self.commit),
                };
                // the short GitHub form has no room for a commit
                if let Some(repo) = self.detail.strip_prefix("github.com/")
                    && self.url.starts_with("https://github.com/")
                    && self.commit.is_empty()
                {
                    let short = named(format!("{repo}{pins}"));
                    if matches!(read(&short), Reading::Ready { source, .. }
                        if source.same_as(self) && source.url == self.url)
                    {
                        return short;
                    }
                }
                named(format!("git:{}{pins}", self.url))
            }
            _ => named(self.url.clone()),
        }
    }

    /// A saved pill has separate fields: `#` in an edited branch is data,
    /// not a delimiter in the mention grammar.
    fn valid_saved(&self) -> bool {
        if !valid_name(&self.name)
            || self
                .url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || [&self.label, &self.detail, &self.branch]
                .iter()
                .any(|s| s.chars().any(char::is_control))
        {
            return false;
        }
        if self.kind != Kind::Git && !(self.branch.is_empty() && self.commit.is_empty()) {
            return false;
        }
        match self.kind {
            Kind::Git => {
                self.branch.trim() == self.branch
                    && valid_pin(&self.commit)
                    && !self.url.contains('#')
                    && git_url(&self.url).is_some_and(|(_, shown, label)| {
                        shown == self.detail && label == self.label
                    })
                    && github_page(&self.url).is_none()
            }
            Kind::Pull => matches!(pull_url(&self.url, Some(&self.name)),
                Some(Reading::Ready { source, .. }) if source == *self),
            Kind::Jira => {
                !self.detail.is_empty()
                    && ev_protocol::valid_jira_issue_key(&self.label)
                    && self
                        .url
                        .strip_prefix("https://")
                        .and_then(|s| s.split_once("/browse/"))
                        == Some((&self.detail, &self.label))
            }
        }
    }

    fn from_input(input: &ev_protocol::VolumeInput) -> Option<Self> {
        let (kind, url) = if !input.pull_request.is_empty() {
            ("gh-pr", &input.pull_request)
        } else if !input.jira.is_empty() {
            ("jira", &input.jira)
        } else {
            ("git", &input.repository)
        };
        let Reading::Ready { mut source, .. } = read(&format!("{}={kind}:{url}", input.name))
        else {
            return None;
        };
        source.branch.clone_from(&input.branch);
        source.commit.clone_from(&input.commit);
        (source.valid_saved() && source.input() == *input).then_some(source)
    }

    /// The input the server copies into the session, for a source.
    fn input(&self) -> ev_protocol::VolumeInput {
        let mut input = ev_protocol::VolumeInput {
            name: self.name.clone(),
            ..ev_protocol::VolumeInput::default()
        };
        match self.kind {
            Kind::Git => {
                input.repository.clone_from(&self.url);
                input.branch.clone_from(&self.branch);
                input.commit.clone_from(&self.commit);
            }
            Kind::Pull => input.pull_request.clone_from(&self.url),
            Kind::Jira => input.jira.clone_from(&self.url),
        }
        input
    }

    pub(crate) fn labeled(self, label: &str) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    /// The same checkout referenced twice is one source: the same address
    /// the server copies from, pinned the same way. The detail is only
    /// what a reader sees, which two endpoints of one repository, or two
    /// tickets of one site, share.
    pub(crate) fn same_as(&self, other: &Source) -> bool {
        self.kind == other.kind
            && self.url == other.url
            && self.branch == other.branch
            && self.commit == other.commit
    }
}

/// What a token means, as far as it is typed.
#[derive(Debug, PartialEq)]
pub(crate) enum Reading {
    /// A known prefix whose body is not complete yet.
    Partial {
        kind: Kind,
        what: &'static str,
        expect: &'static str,
    },
    /// A token that reads.
    Ready {
        source: Source,
        /// "GitHub pull request #123".
        title: String,
        /// "of github.com/cirocosta/ev".
        detail: String,
        /// Short facts: transport, branch, the folder.
        facts: Vec<(&'static str, String)>,
    },
    /// A token that cannot be read, and why.
    Wrong(String),
}

fn split_repo(body: &str) -> Option<(&str, &str)> {
    let (owner, repo) = body.split_once('/')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(repo)).then_some((owner, repo))
}

/// Whether the server takes `name` as an input's folder.
fn valid_name(name: &str) -> bool {
    ev_protocol::valid_input_name(name, false)
}

fn valid_pin(commit: &str) -> bool {
    commit.is_empty() || (commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The repository part of a Git URL: its transport, host/path for
/// display, and the folder it would be cloned as.
fn git_url(url: &str) -> Option<(&'static str, String, String)> {
    let (transport, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest.to_owned())
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http", rest.to_owned())
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        ("ssh", rest.trim_start_matches("git@").to_owned())
    } else if url.starts_with('/') || url.starts_with("~/") {
        ("local path", url.to_owned())
    } else if let Some((user_host, path)) = url.split_once(':')
        && user_host.contains('@')
        && !path.is_empty()
    {
        let host = user_host.rsplit('@').next().unwrap_or(user_host);
        ("ssh", format!("{host}/{path}"))
    } else {
        return None;
    };
    let shown = rest
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned();
    let folder = shown.rsplit('/').next()?.to_owned();
    (!folder.is_empty() && shown.contains('/') || transport == "local path")
        .then_some((transport, shown, folder))
}

/// Whether `host` is GitHub's own: a host name has no case.
fn is_github(host: &str) -> bool {
    host.eq_ignore_ascii_case("github.com")
}

/// What follows `github.com/` in a web address there, as it was written.
fn github_path(url: &str) -> Option<&str> {
    let (host, path) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?
        .split_once('/')?;
    is_github(host).then_some(path)
}

fn github_page(url: &str) -> Option<(&str, &str, &str)> {
    let (owner, rest) = github_path(url)?.split_once('/')?;
    let (repo, page) = rest.split_once('/')?;
    (!page.is_empty()).then_some((owner, repo, page))
}

/// A pull request by its web address on GitHub or any other host:
/// `http(s)://HOST/OWNER/REPO/pull/N`, a tab, query or anchor after N
/// ignored.
fn pull_url(body: &str, name: Option<&str>) -> Option<Reading> {
    let rest = body
        .strip_prefix("https://")
        .or_else(|| body.strip_prefix("http://"))?;
    let mut parts = rest.split('/');
    let (host, owner, repo, segment) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if segment != "pull" || host.is_empty() || owner.is_empty() || repo.is_empty() {
        return None;
    }
    let number = parts.next().unwrap_or_default();
    let number = number.split(['?', '#']).next().unwrap_or(number);
    let github = is_github(host);
    let repo_path = &rest[host.len() + 1..][..owner.len() + 1 + repo.len()];
    if github && split_repo(repo_path).is_none() {
        return None;
    }
    let title = if github {
        "GitHub pull request"
    } else {
        "Pull request"
    };
    Some(pull_number(title, number).unwrap_or_else(|| {
        pull(
            name,
            &format!("{host}/{owner}/{repo}"),
            owner,
            repo,
            number,
            title,
        )
    }))
}

/// What a pull request number that does not read says: none yet, or one
/// with more than digits.
fn pull_number(what: &'static str, number: &str) -> Option<Reading> {
    if number.is_empty() {
        Some(Reading::Partial {
            kind: Kind::Pull,
            what,
            expect: "its number",
        })
    } else if !number.chars().all(|c| c.is_ascii_digit()) {
        Some(Reading::Wrong(format!(
            "\u{201c}{number}\u{201d} is not a pull request number"
        )))
    } else {
        None
    }
}

/// Pull request `number` of `shown` (HOST/OWNER/REPO), in folder `name`
/// or `pr-N`.
fn pull(
    name: Option<&str>,
    shown: &str,
    owner: &str,
    repo: &str,
    number: &str,
    title: &str,
) -> Reading {
    let folder = name.map_or_else(|| format!("pr-{number}"), str::to_owned);
    Reading::Ready {
        source: Source::new(
            Kind::Pull,
            &folder,
            &format!("{owner}/{repo} #{number}"),
            "",
        )
        .labeled(&format!("{repo}#{number}"))
        .at(format!("https://{shown}/pull/{number}")),
        title: format!("{title} #{number}"),
        detail: format!("of {shown}"),
        facts: vec![
            ("checkout", "head of the PR".into()),
            ("folder", format!("./{folder}")),
        ],
    }
}

/// The token of a repository saved as a recent, mended: one saved as
/// `OWNER/REPO#123` before short tokens were checked reads as a pull
/// request now, so it is spelled with `git:` and its saved `url` again.
pub(crate) fn repository_token<'a>(token: &'a str, url: &str) -> Cow<'a, str> {
    let (name, spec) = match token.split_once('=') {
        Some((name, spec)) if !name.contains(':') => (Some(name), spec),
        _ => (None, token),
    };
    match (read(token), spec.split_once('#')) {
        (Reading::Ready { source, .. }, Some((_, pins))) if source.kind == Kind::Pull => {
            let name = name.map_or_else(String::new, |n| format!("{n}="));
            Cow::Owned(format!("{name}git:{url}#{pins}"))
        }
        _ => Cow::Borrowed(token),
    }
}

/// Reads `token`, the text after `@` up to the next space. A source
/// whose folder, named or inferred, the server would refuse does not
/// read: `@git:/` infers no folder at all.
pub(crate) fn read(token: &str) -> Reading {
    match read_grammar(token) {
        Reading::Ready { source, .. } if !valid_name(&source.name) => invalid_folder(&source.name),
        reading => reading,
    }
}

fn invalid_folder(name: &str) -> Reading {
    Reading::Wrong(format!(
        "\u{201c}{name}\u{201d} is not a folder name: write NAME= before the source"
    ))
}

/// [`read`]'s grammar, before the folder is checked.
#[allow(clippy::too_many_lines)] // one grammar, one kind per arm
fn read_grammar(token: &str) -> Reading {
    // `name=` names the folder; the name comes before the prefix
    let (name, spec) = match token.split_once('=') {
        Some((name, spec)) if !name.contains(':') => (Some(name), spec),
        _ => (None, token),
    };
    if let Some(name) = name
        && !valid_name(name)
    {
        return Reading::Wrong(format!(
            "\u{201c}{name}\u{201d} is not a folder name: use letters, digits, dots, \
             underscores or hyphens"
        ));
    }
    let named = |rest: String| {
        read(&format!(
            "{}{rest}",
            name.map_or_else(String::new, |n| format!("{n}="))
        ))
    };
    // a URL after @ says what it is by its shape
    if spec.starts_with("https://") || spec.starts_with("http://") || spec.starts_with("git@") {
        // a pull request's address on any host, GitHub's or an Enterprise one
        return if spec.contains("/pull/") {
            named(format!("gh-pr:{spec}"))
        } else if spec.contains("/browse/") {
            named(format!("jira:{spec}"))
        } else {
            named(format!("git:{spec}"))
        };
    }
    // OWNER/REPO is GitHub; OWNER/REPO#123 one of its pull requests
    if !spec.contains(':') && spec.contains('/') {
        return named(format!("gh:{spec}"));
    }
    let Some((prefix, body)) = spec.split_once(':') else {
        return Reading::Wrong("A source needs a kind or an address".into());
    };
    let folder = |inferred: &str| name.unwrap_or(inferred).to_owned();
    match prefix {
        "git" => {
            let mut parts = body.splitn(3, '#');
            let url = parts.next().unwrap_or_default();
            let branch = parts.next().unwrap_or_default();
            let commit = parts.next().unwrap_or_default();
            // a tab of the repository's front page, and an anchor in it
            let (url, branch, commit) = match url.split_once('?') {
                Some((url, _)) if github_path(url).is_some() => (url, "", ""),
                _ => (url, branch, commit),
            };
            if let Some((owner, repo, page)) = github_page(url) {
                return Reading::Wrong(format!(
                    "\u{201c}{page}\u{201d} is a page of {owner}/{repo}: use {owner}/{repo}, \
                     then #branch if not the default"
                ));
            }
            // an owner and its slash is a GitHub repository half typed
            let owner_only = !url.contains(':') && !url.contains('.') && url.ends_with('/');
            let partial = Reading::Partial {
                kind: Kind::Git,
                what: "Git repository",
                expect: if owner_only {
                    "the repository's name after the owner"
                } else {
                    "OWNER/REPO, or a URL: https://\u{2026}, git@host:\u{2026} or /path"
                },
            };
            if url.is_empty() || url == "https://" || url == "git@" {
                return partial;
            }
            // OWNER/REPO alone is on GitHub, almost always the case
            let github = split_repo(url).filter(|_| !url.contains(':'));
            let found = github.map_or_else(
                || git_url(url),
                |(owner, repo)| {
                    let repo = repo.trim_end_matches(".git");
                    Some((
                        "https",
                        format!("github.com/{owner}/{repo}"),
                        repo.to_owned(),
                    ))
                },
            );
            // an owner, or an owner and its slash, is GitHub still being typed
            let typing = !url.contains(':')
                && !url.contains('.')
                && (url.ends_with('/') || !url.contains('/'));
            let Some((transport, shown, inferred)) = found else {
                return if typing || "https://".starts_with(url) || "ssh://".starts_with(url) {
                    partial
                } else {
                    Reading::Wrong(format!(
                        "\u{201c}{url}\u{201d} is not a Git URL: use OWNER/REPO for GitHub, \
                         https://, ssh:// or git@host:path"
                    ))
                };
            };
            if !valid_pin(commit) {
                return Reading::Wrong("A commit is its full 40-character hash".into());
            }
            let folder = folder(&inferred);
            let mut facts = vec![(
                "transport",
                if github.is_some() {
                    "https \u{b7} GitHub by default".to_owned()
                } else {
                    transport.to_owned()
                },
            )];
            facts.push((
                "branch",
                if branch.is_empty() {
                    "default".into()
                } else {
                    branch.into()
                },
            ));
            if !commit.is_empty() {
                facts.push(("commit", commit[..12].to_owned()));
            }
            facts.push(("folder", format!("./{folder}")));
            let endpoint = if github.is_some() {
                format!("https://{shown}.git")
            } else {
                url.to_owned()
            };
            Reading::Ready {
                source: Source::new(Kind::Git, &folder, &shown, branch)
                    .pinned(commit)
                    .labeled(&inferred)
                    .at(endpoint),
                title: "Git repository".into(),
                detail: shown,
                facts,
            }
        }
        "gh" | "repo" => {
            let body = github_path(body).unwrap_or(body);
            let (repo, branch) = body.split_once('#').unwrap_or((body, ""));
            if !branch.is_empty() && branch.chars().all(|c| c.is_ascii_digit()) {
                return named(format!("gh-pr:{body}"));
            }
            match split_repo(repo.trim_end_matches('/')) {
                Some((owner, repo_name)) => {
                    let repo_name = repo_name.trim_end_matches(".git");
                    let shown = format!("github.com/{owner}/{repo_name}");
                    let folder = folder(repo_name);
                    Reading::Ready {
                        source: Source::new(Kind::Git, &folder, &shown, branch)
                            .labeled(repo_name)
                            .at(format!("https://{shown}.git")),
                        title: "GitHub repository".into(),
                        detail: shown,
                        facts: vec![
                            ("transport", "https".into()),
                            (
                                "branch",
                                if branch.is_empty() {
                                    "default".into()
                                } else {
                                    branch.into()
                                },
                            ),
                            ("folder", format!("./{folder}")),
                        ],
                    }
                }
                None => Reading::Partial {
                    kind: Kind::Git,
                    what: "GitHub repository",
                    expect: "OWNER/REPO, then #branch if not the default",
                },
            }
        }
        "gh-pr" => {
            if let Some(read) = pull_url(body, name) {
                return read;
            }
            // the short form: OWNER/REPO#NUMBER
            let title = "GitHub pull request";
            let Some((owner, repo, number)) = body
                .split_once('#')
                .and_then(|(repo, number)| split_repo(repo).map(|(o, r)| (o, r, number)))
            else {
                return Reading::Partial {
                    kind: Kind::Pull,
                    what: title,
                    expect: "OWNER/REPO#NUMBER or the pull request's URL",
                };
            };
            pull_number(title, number).unwrap_or_else(|| {
                pull(
                    name,
                    &format!("github.com/{owner}/{repo}"),
                    owner,
                    repo,
                    number,
                    title,
                )
            })
        }
        "jira" => {
            let (site, key) = match body.split_once("/browse/") {
                Some((site, key)) => (
                    site.trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .to_owned(),
                    // Jira's own Copy link adds a query to the key
                    key.split(['/', '?', '#']).next().unwrap_or(key),
                ),
                None => (String::new(), body),
            };
            let key = key.to_ascii_uppercase();
            if !ev_protocol::valid_jira_issue_key(&key) {
                return Reading::Partial {
                    kind: Kind::Jira,
                    what: "Jira ticket",
                    expect: "a key like EV-212, or the ticket's browse URL",
                };
            }
            let folder = folder(&key);
            if site.is_empty() {
                return if valid_name(&folder) {
                    Reading::Partial {
                        kind: Kind::Jira,
                        what: "Jira ticket",
                        expect: "the ticket's browse URL",
                    }
                } else {
                    invalid_folder(&folder)
                };
            }
            Reading::Ready {
                source: Source::new(Kind::Jira, &folder, &site, "")
                    .labeled(&key)
                    .at(format!("https://{site}/browse/{key}")),
                title: format!("Jira ticket {key}"),
                detail: format!("on {site}"),
                facts: vec![("folder", format!("./{folder}"))],
            }
        }
        other => Reading::Wrong(format!(
            "\u{201c}{other}:\u{201d} is not a kind: try git:, gh:, gh-pr: or jira:"
        )),
    }
}

/// Where the word that ends at or runs through `at` starts: just past the
/// whitespace before it, which may be wider than a byte (NBSP, U+3000).
fn word_start(text: &str, at: usize) -> usize {
    text[..at].rfind(char::is_whitespace).map_or(0, |space| {
        space + text[space..].chars().next().map_or(1, char::len_utf8)
    })
}

/// The `@` token the caret is in: its byte range, `@` included.
pub(crate) fn token_at(text: &str, caret: usize) -> Option<(usize, usize)> {
    let caret = caret.min(text.len());
    let start = word_start(text, caret);
    let end = text[caret..]
        .find(char::is_whitespace)
        .map_or(text.len(), |at| caret + at);
    text[start..].starts_with('@').then_some((start, end))
}

/// The reading of the token under the caret of `field`, unless Escape
/// kept that token as plain text: the token's range after `@`, and what
/// it reads.
fn reading_of(field: &TextFieldState, refs: &Refs) -> Option<(Range<usize>, Reading)> {
    if refs.literal_prompt() {
        return None;
    }
    let text = field.text();
    let (start, end) = token_at(text, field.selection().1)?;
    if !refs.unattached_token(start, end) {
        return None;
    }
    read_in(&text[start + 1..end]).map(|reading| (start + 1..end, reading))
}

/// Whether Escape kept the token at `start..end` as text: that one
/// occurrence, not the same words elsewhere.
fn kept_at(literal: &[Range<usize>], start: usize, end: usize) -> bool {
    literal.iter().any(|r| r.start == start && r.end == end)
}

/// Whether `token` (the text after `@`) is plainly a source: a URL, a
/// source kind, or OWNER/REPO. Places, `repo:` and plain words are the
/// mention picker's on Home.
fn is_source_token(token: &str) -> bool {
    let spec = match token.split_once('=') {
        Some((name, spec)) if !name.contains(':') => spec,
        _ => token,
    };
    let address = ["https://", "http://", "git@"];
    if source_prefixes()
        .chain(address)
        .any(|prefix| spec.starts_with(prefix))
    {
        return true;
    }
    !spec.contains(':') && spec.contains('/') && !spec.starts_with('/') && !spec.starts_with('~')
}

/// read inline sources, leaving other tokens to the mention picker.
pub(crate) fn read_in(token: &str) -> Option<Reading> {
    is_source_token(token).then(|| read(token))
}

/// Ends the token under the caret with a space, which attaches it.
fn end_token(field: &mut TextFieldState) {
    if let Some((_, end)) = token_at(field.text(), field.selection().1) {
        field.select(end, end);
        field.insert(" ");
    }
}

/// The keys of the message, taken in order before the field sees them,
/// so focus stays in the field. A pill is one unit: an arrow onto it
/// selects it, Enter or Space then opens it, Backspace and Delete take it
/// whole, Shift extends over it. Tab and Enter attach a ready token,
/// and Escape keeps it as plain text. The pills follow the text before each
/// key: the caret tells which of two equal words an edit took, until
/// another key moves it.
pub(crate) struct StripKeys<'a> {
    /// The text revision and caret the hook was made at, and whether the
    /// token there takes Tab: a frame whose events changed neither reads
    /// nothing again.
    read_at: (u64, usize, bool),
    refs: &'a mut Refs,
    /// Where the edits since the hook was made put their bytes.
    region: Option<Range<usize>>,
}

impl StripKeys<'_> {
    fn follow(&mut self, message: &TextFieldState) {
        let Some((from, old_end, new_len)) = self.refs.follow(message) else {
            return;
        };
        let (start, end) = self
            .region
            .take()
            .map_or((from, old_end), |r| (r.start.min(from), r.end.max(old_end)));
        self.region = Some(start..end + new_len - (old_end - from));
    }

    /// Follows the last edit too, and returns where the new bytes are.
    pub(crate) fn finish(mut self, message: &TextFieldState) -> Option<Range<usize>> {
        self.follow(message);
        self.region
    }

    fn ranges(&self) -> impl Iterator<Item = &Range<usize>> {
        self.refs.pills.iter().map(|p| &p.range)
    }

    fn behind(&self, at: usize) -> Option<Range<usize>> {
        self.ranges().find(|r| r.start < at && at <= r.end).cloned()
    }

    fn ahead(&self, at: usize) -> Option<Range<usize>> {
        self.ranges().find(|r| r.start <= at && at < r.end).cloned()
    }

    fn pill_keys(&mut self, key: &ev_host::KeyEvent, state: &mut TextFieldState) -> bool {
        let m = key.modifiers;
        let (anchor, head) = state.selection();
        let (lo, hi) = (anchor.min(head), anchor.max(head));
        let whole = self
            .ranges()
            .find(|r| r.start == lo && r.end == hi)
            .cloned();
        if let Some(r) = whole
            && !m.shift()
        {
            match key.key {
                Key::Left => state.select(r.start, r.start),
                Key::Right | Key::Escape => state.select(r.end, r.end),
                Key::Enter | Key::Space => {
                    let pill = self.refs.pills.iter().find(|p| p.range == r);
                    if let Some(id) = pill.map(|p| p.id) {
                        self.refs.open_pill(id);
                    }
                }
                Key::Backspace | Key::Delete => state.insert(""),
                _ => return false,
            }
            return true;
        }
        let collapsed = anchor == head;
        match key.key {
            Key::Backspace if collapsed && !m.shift() => match self.behind(head) {
                Some(r) => {
                    state.select(r.start, r.end);
                    state.insert("");
                }
                None => return false,
            },
            Key::Delete if collapsed && !m.shift() => match self.ahead(head) {
                Some(r) => {
                    state.select(r.start, r.end);
                    state.insert("");
                }
                None => return false,
            },
            // Shift extends the selection over the pill whole
            Key::Left if m.shift() => match self.behind(head) {
                Some(r) => state.select(anchor, r.start),
                None => return false,
            },
            Key::Right if m.shift() => match self.ahead(head) {
                Some(r) => state.select(anchor, r.end),
                None => return false,
            },
            // an arrow onto a pill, by letter or by word, selects it
            Key::Left if collapsed => match self.behind(head) {
                Some(r) => state.select(r.end, r.start),
                None => return false,
            },
            Key::Right if collapsed => match self.ahead(head) {
                Some(r) => state.select(r.start, r.end),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}

impl ev_ui::TextFieldHook for StripKeys<'_> {
    fn event(&mut self, _: usize, event: &Event, state: &mut TextFieldState) -> bool {
        self.follow(state);
        let Event::Key(key) = event else { return false };
        let m = key.modifiers;
        if key.state != KeyState::Down || m.ctrl() || m.meta() {
            return false;
        }
        if self.pill_keys(key, state) {
            return true;
        }
        if m.alt() || m.shift() {
            return false;
        }
        let Some((_, reading)) = reading_of(state, self.refs) else {
            return false;
        };
        match (key.key, &reading) {
            (Key::Tab | Key::Enter, Reading::Ready { .. }) => end_token(state),
            (Key::Escape, _) => {
                let token = token_at(state.text(), state.selection().1);
                if let Some((start, end)) = token {
                    self.refs.keep_literal(start..end);
                }
            }
            _ => return false,
        }
        true
    }

    /// Tab belongs to the field while the style claims it (the mention
    /// picker has rows) or while it means attach here; asked
    /// after the frame's events, so a token typed this frame counts.
    fn wants_tabs(&mut self, state: &TextFieldState, style: bool) -> bool {
        let (revision, caret, takes_tab) = self.read_at;
        if style {
            return true;
        }
        if (state.revision(), state.selection().1) == (revision, caret) {
            return takes_tab;
        }
        matches!(
            reading_of(state, self.refs),
            Some((_, Reading::Ready { .. }))
        )
    }
}

/// A source referenced inline: its label stands in the text, drawn as a
/// pill, at `range`. The id keeps an open editor on its pill while others
/// come and go.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pill {
    #[serde(skip)]
    pub(crate) id: u64,
    pub(crate) range: Range<usize>,
    pub(crate) source: Source,
}

/// Moves `items` for one edit that replaced `old[from..old_end]` with
/// `new_len` bytes: those after it shift, those it touched are dropped.
/// `range` is where an item keeps its bytes: a pill's, or a bare range.
fn shift<T>(
    items: &mut Vec<T>,
    range: fn(&mut T) -> &mut Range<usize>,
    (from, old_end, new_len): (usize, usize, usize),
) {
    items.retain_mut(|item| {
        let r = range(item);
        if r.end <= from {
            return true;
        }
        if r.start >= old_end {
            *r = r.start + new_len - (old_end - from)..r.end + new_len - (old_end - from);
            return true;
        }
        false
    });
}

/// Where a pill keeps its bytes, for [`shift`].
fn pill_range(pill: &mut Pill) -> &mut Range<usize> {
    &mut pill.range
}

/// Extending or joining a word changes the token even when none of its
/// old bytes were replaced. Escape applies only to the complete word.
fn shift_literals(ranges: &mut Vec<Range<usize>>, text: &str, edit: (usize, usize, usize)) {
    shift(ranges, |r| r, edit);
    ranges.retain(|r| {
        text.get(..r.start)
            .is_some_and(|s| s.chars().next_back().is_none_or(char::is_whitespace))
            && text
                .get(r.end..)
                .is_some_and(|s| s.chars().next().is_none_or(char::is_whitespace))
    });
}

/// The one edit between `old` and `new`: where it starts, where it ends
/// in `old`, and how many bytes it put there.
fn edit_between(old: &str, new: &str) -> (usize, usize, usize) {
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let room = old.len().min(new.len()) - start;
    let mut end = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
        end -= 1;
    }
    (start, old.len() - end, new.len() - end - start)
}

/// The `@` words of `text` and where each is: (start, end).
pub(crate) fn tokens(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    text.split_inclusive(char::is_whitespace)
        .filter_map(move |word| {
            let start = at;
            at += word.len();
            let bare = word.trim_end();
            (bare.len() > 1 && bare.starts_with('@')).then_some((start, start + bare.len()))
        })
}

/// Broken tokens, keyed by the text revision and the kept-text count
/// they were found for.
type Scan = ((u64, usize), Vec<Range<usize>>);

/// The reading under the caret, keyed by the text revision, the caret
/// and the kept-text count it was read for.
type CaretRead = ((u64, usize, usize), Option<(Range<usize>, Reading)>);

/// The pills of one message field, and what its strip and editor keep.
#[derive(Default)]
pub(crate) struct Refs {
    pub(crate) pills: Vec<Pill>,
    /// A recovered prompt is literal, even after removing its last attachment.
    recovered: Option<Vec<(u64, Source)>>,
    next_id: u64,
    /// The message as the pills last knew it.
    known: String,
    /// The tokens Escape kept as plain text, where they are: they move
    /// with edits as pills do, and an edit inside one reads it again.
    pub(crate) literal: Vec<Range<usize>>,
    scan: Option<Scan>,
    caret_read: Option<CaretRead>,
    /// The marks [`Refs::paint_marks`] hands the field, kept so a frame
    /// does not allocate them.
    painted: Vec<(Range<usize>, Paint)>,
    /// Folder and branch edits, for [`Refs::revision`].
    edits: u64,
    /// The pill whose editor is open, and its fields.
    pub(crate) open: Option<u64>,
    pub(crate) name: TextFieldState,
    branch: TextFieldState,
    pub(crate) name_error: Option<String>,
    focus_editor: bool,
    /// The message wants the keyboard back (an editor closed).
    pub(crate) refocus: bool,
    /// Pills an undo turned back into their tokens, with the token now
    /// at their place: a redo that brings the label back brings the
    /// pill, which the field's history does not hold.
    undone: Vec<(String, Pill)>,
}

impl Refs {
    // A pill label is display text, not part of a new source's address.
    fn unattached_token(&self, start: usize, end: usize) -> bool {
        let next = self.pills.partition_point(|p| p.range.end <= start);
        self.pills.get(next).is_none_or(|p| p.range.start >= end)
            && !kept_at(&self.literal, start, end)
    }

    pub(crate) fn keep_literal(&mut self, token: Range<usize>) {
        self.literal
            .retain(|r| r.end <= token.start || r.start >= token.end);
        self.literal.push(token);
        self.scan = None;
        self.caret_read = None;
    }

    pub(crate) fn valid_spans(text: &str, pills: &[Pill], literal: &[Range<usize>]) -> bool {
        let mut ranges: Vec<_> = pills.iter().map(|p| &p.range).chain(literal).collect();
        ranges.sort_unstable_by_key(|r| r.start);
        let mut end = 0;
        for r in ranges {
            if r.start < end || text.get(r.clone()).is_none_or(str::is_empty) {
                return false;
            }
            end = r.end;
        }
        literal.iter().all(|r| text[r.clone()].starts_with('@'))
            && pills
                .iter()
                .all(|p| text[p.range.clone()] == p.source.label)
    }

    pub(crate) fn from_saved(
        text: &str,
        mut pills: Vec<Pill>,
        literal: Vec<Range<usize>>,
    ) -> Option<Self> {
        if !Self::valid_spans(text, &pills, &literal) {
            return None;
        }
        pills.sort_by_key(|p| p.range.start);
        for (id, pill) in pills.iter_mut().enumerate() {
            if !pill.source.valid_saved() {
                return None;
            }
            pill.id = id as u64;
        }
        Some(Self {
            next_id: pills.len() as u64,
            known: text.to_owned(),
            pills,
            literal,
            ..Self::default()
        })
    }

    pub(crate) fn recorded(inputs: &[ev_protocol::VolumeInput]) -> Result<Self, String> {
        let mut recovered: Vec<(u64, Source)> = Vec::with_capacity(inputs.len());
        for (id, input) in inputs.iter().enumerate() {
            let source = Source::from_input(input)
                .filter(|s| !recovered.iter().any(|(_, other)| other.name == s.name))
                .ok_or_else(|| format!("Home cannot edit the recorded source '{}'.", input.name))?;
            recovered.push((id as u64, source));
        }
        Ok(Self {
            next_id: inputs.len() as u64,
            recovered: Some(recovered),
            ..Self::default()
        })
    }

    pub(crate) fn literal_prompt(&self) -> bool {
        self.recovered.is_some()
    }

    pub(crate) fn leave_recovery(&mut self) {
        debug_assert!(!self.has_attachments());
        self.recovered = None;
    }

    pub(crate) fn has_attachments(&self) -> bool {
        self.recovered
            .as_ref()
            .is_some_and(|items| !items.is_empty())
    }

    pub(crate) fn sources(&self) -> impl Iterator<Item = (u64, &Source, Option<&Range<usize>>)> {
        self.pills
            .iter()
            .map(|p| (p.id, &p.source, Some(&p.range)))
            .chain(
                self.recovered
                    .iter()
                    .flatten()
                    .map(|(id, s)| (*id, s, None)),
            )
    }

    fn source(&self, id: u64) -> Option<&Source> {
        self.sources()
            .find(|(key, ..)| *key == id)
            .map(|(_, s, _)| s)
    }

    /// Takes `message` as it is, with no pills: a text set from outside.
    pub(crate) fn reset(&mut self, message: &TextFieldState) {
        self.pills.clear();
        self.undone.clear();
        self.literal.clear();
        self.open = None;
        self.scan = None;
        message.text().clone_into(&mut self.known);
    }

    /// Takes a field these pills were not last measured against (Home's
    /// box made anew): the broken-token scan, kept by the old field's
    /// revision, is dropped, and the pills follow the text.
    pub(crate) fn rejoin(&mut self, message: &TextFieldState) {
        // another field: its revisions are not the ones the caches saw
        self.scan = None;
        self.caret_read = None;
        self.follow_edits(message);
    }

    /// Replaces `range` of the message with `with` as one edit that undo
    /// takes back, moving the pills after it.
    fn replace(&mut self, message: &mut TextFieldState, range: Range<usize>, with: &str) {
        // `known` is set from the result below: what came before is followed
        self.follow_edits(message);
        message.select(range.start, range.end);
        message.insert(with);
        let edit = (range.start, range.end, with.len());
        shift(&mut self.pills, pill_range, edit);
        shift_literals(&mut self.literal, message.text(), edit);
        message.text().clone_into(&mut self.known);
    }

    /// Moves the pills for what the field did to the text since, and
    /// returns where the new bytes are. Nothing moves while an input
    /// method composes: its marked text is not the message yet, and the
    /// commit is followed as one edit with what came before it.
    pub(crate) fn follow_edits(&mut self, message: &TextFieldState) -> Option<Range<usize>> {
        let (from, _, new_len) = self.follow(message)?;
        Some(from..from + new_len)
    }

    /// The edit [`Refs::follow_edits`] followed: where it starts, where it
    /// ended in the old text, and how many bytes it put there.
    fn follow(&mut self, message: &TextFieldState) -> Option<(usize, usize, usize)> {
        let new = message.text();
        if self.literal_prompt() || new == self.known || message.composition().is_some() {
            return None;
        }
        // an edit leaves the caret at its end. the same word twice in a row
        // reads the same whichever of the two went: the caret knows
        let caret = message.selection().1;
        let same_tail = self.known.strip_suffix(&new[caret..]);
        let (from, old_end, new_len) = match same_tail {
            Some(old) => edit_between(old, &new[..caret]),
            None => edit_between(&self.known, new),
        };
        // an undo that brings a pill's token back makes it that token again,
        // kept for a redo: the pill the edit covered, or the one left as the
        // tail of the @ word the edit restored just before it. the token
        // must read as the pill's repository, though its editor may have
        // changed the branch or folder since. any other edit leaves a pill
        // a pill, an @ typed before it included
        let mut undone = Vec::new();
        if message.undone() {
            let token = |at: usize, pill: &Pill| {
                let word = word_start(new, at);
                let end = new[word..]
                    .find(char::is_whitespace)
                    .map_or(new.len(), |end| word + end);
                let reads_back = new[word..].starts_with('@')
                    && matches!(
                        read_in(&new[word + 1..end]),
                        Some(Reading::Ready { source, .. })
                            if source.kind == pill.source.kind && source.detail == pill.source.detail
                    );
                reads_back.then_some(word..end)
            };
            let back = |word: Range<usize>, pill: &Pill| {
                let token = new[word.clone()].to_owned();
                (
                    token,
                    Pill {
                        range: word,
                        ..pill.clone()
                    },
                )
            };
            for pill in &self.pills {
                let covered = pill.range.start < old_end && pill.range.end > from;
                if covered && let Some(word) = token(from, pill) {
                    undone.push(back(word, pill));
                }
            }
            shift(&mut self.pills, pill_range, (from, old_end, new_len));
            let restored_end = from + new_len;
            self.pills.retain(|pill| {
                let tail = pill.range.start == restored_end;
                match token(pill.range.start, pill).filter(|word| tail && word.start <= from) {
                    Some(word) => {
                        undone.push(back(word, pill));
                        false
                    }
                    None => true,
                }
            });
        } else {
            shift(&mut self.pills, pill_range, (from, old_end, new_len));
        }
        shift_literals(&mut self.literal, new, (from, old_end, new_len));
        // a redo: a token kept above is its label again, in its place;
        // an ordinary edit that reads the same is only words
        let redone = message.redone();
        let mut restored = false;
        self.undone.retain(|(token, pill)| {
            let at = pill.range.start;
            let label = &pill.source.label;
            let was = self
                .known
                .get(at..)
                .is_some_and(|t| t.starts_with(token.as_str()));
            let ends = at + label.len();
            let is = new.get(at..ends) == Some(label.as_str())
                && new[ends..].chars().next().is_none_or(char::is_whitespace);
            if redone && was && is && (at..at + token.len()).contains(&from) {
                let mut back = pill.clone();
                back.range = at..ends;
                self.pills.push(back);
                restored = true;
                return false;
            }
            // only the next edits can redo it
            new.get(at..).is_some_and(|t| t.starts_with(token.as_str()))
        });
        if restored {
            self.pills.sort_by_key(|p| p.range.start);
        }
        self.undone.extend(undone);
        // keep the newest: the next redo wants the last undo's pills
        let over = self.undone.len().saturating_sub(32);
        self.undone.drain(..over);
        if self
            .open
            .is_some_and(|id| !self.pills.iter().any(|p| p.id == id))
        {
            self.open = None;
        }
        new.clone_into(&mut self.known);
        Some((from, old_end, new_len))
    }

    /// Changes with every pill made, renamed or removed: with the text's
    /// revision, what a frozen request is compared against.
    pub(crate) fn revision(&self) -> u64 {
        self.next_id + self.edits
    }

    pub(crate) fn pill(&self, id: u64) -> Option<&Pill> {
        self.pills.iter().find(|p| p.id == id)
    }

    pub(crate) fn open_pill(&mut self, id: u64) {
        let Some(source) = self.source(id) else {
            return;
        };
        let (name, branch) = (source.name.clone(), source.branch.clone());
        self.open = Some(id);
        self.name.set_text(&name);
        self.branch.set_text(&branch);
        self.name_error = None;
        self.focus_editor = true;
    }

    pub(crate) fn close_editor(&mut self) {
        self.open = None;
        self.name_error = None;
        self.refocus = true;
    }

    /// Takes the editor's name and branch for its pill, and for every
    /// pill of the same source; refuses a bad or taken folder name.
    pub(crate) fn apply(&mut self) -> bool {
        let Some(id) = self.open else {
            return true;
        };
        let Some(source) = self.source(id).cloned() else {
            return true;
        };
        let name = self.name.text().trim().to_owned();
        if !valid_name(&name) {
            self.name_error = Some(
                "A folder name is 1 to 64 letters, digits, dots, underscores or hyphens".into(),
            );
            return false;
        }
        if self.taken(&name, &source, &[])
            || self
                .recovered
                .iter()
                .flatten()
                .any(|(key, s)| *key != id && s.name == name)
        {
            self.name_error = Some(format!("Another source is already ./{name}"));
            return false;
        }
        let branch = self.branch.text().trim().to_owned();
        self.edits += 1;
        let inline = self
            .pills
            .iter_mut()
            .filter(|p| p.source.same_as(&source))
            .map(|p| &mut p.source);
        let recovered = self
            .recovered
            .iter_mut()
            .flatten()
            .filter(|(key, _)| *key == id)
            .map(|(_, s)| s);
        for s in inline.chain(recovered) {
            s.name.clone_from(&name);
            // a commit belongs to its branch: another branch drops it
            if s.kind == Kind::Git && s.branch != branch {
                s.branch.clone_from(&branch);
                s.commit.clear();
            }
        }
        self.close_editor();
        true
    }

    /// Whether folder `name` belongs to a source other than `source`,
    /// among existing and pending pills.
    fn taken(&self, name: &str, source: &Source, pending: &[Source]) -> bool {
        self.pills
            .iter()
            .map(|p| &p.source)
            .chain(pending)
            .any(|s| s.name == name && !s.same_as(source))
    }

    /// The folder for a new `source`: the one its earlier reference has,
    /// else its own name, made unique with its owner or a number.
    fn folder_for(&self, source: &Source, pending: &[Source]) -> String {
        let earlier = self
            .pills
            .iter()
            .map(|p| &p.source)
            .chain(pending)
            .find(|s| s.same_as(source));
        if let Some(same) = earlier {
            return same.name.clone();
        }
        let free = |name: &str| !self.taken(name, source, pending);
        if free(&source.name) {
            return source.name.clone();
        }
        let owner = source.detail.rsplit('/').nth(1).unwrap_or("src");
        let with_owner = format!("{owner}-{}", source.name);
        if free(&with_owner) {
            return with_owner;
        }
        // there are far fewer sources than numbers to try
        (2..1000)
            .map(|n| format!("{}-{n}", source.name))
            .find(|name| free(name))
            .unwrap_or_default()
    }

    /// Removes the pill with the open editor, its words, and one space.
    pub(crate) fn remove_open(&mut self, message: &mut TextFieldState) {
        if let (Some(items), Some(id)) = (&mut self.recovered, self.open) {
            items.retain(|(key, _)| *key != id);
            self.edits += 1;
            self.close_editor();
            return;
        }
        self.follow_edits(message);
        let Some(range) = self
            .open
            .and_then(|id| self.pill(id))
            .map(|p| p.range.clone())
        else {
            return;
        };
        let end = if message.text()[range.end..].starts_with(' ') {
            range.end + 1
        } else {
            range.end
        };
        self.replace(message, range.start..end, "");
        self.close_editor();
    }

    /// A token finished by a space typed or pasted in `region` becomes a
    /// pill in place, its label in the text. Tokens that do not read, that
    /// Escape kept, or whose space was not just typed (as after an undo)
    /// stay as they are. Each change is its own edit, so undo turns a pill
    /// back into its token.
    pub(crate) fn lift(&mut self, message: &mut TextFieldState, region: Range<usize>) -> bool {
        self.lift_where(message, &|text, end| {
            text[end..].starts_with(char::is_whitespace) && region.start <= end && end < region.end
        })
    }

    /// Makes a pill of every reference that reads, the last one too
    /// though nothing follows it: what a message says when it is sent.
    pub(crate) fn finish(&mut self, message: &mut TextFieldState) {
        self.follow_edits(message);
        self.lift_where(message, &|_, _| true);
    }

    fn lift_where(
        &mut self,
        message: &mut TextFieldState,
        ends: &dyn Fn(&str, usize) -> bool,
    ) -> bool {
        if self.literal_prompt() {
            return false;
        }
        let text = message.text().to_owned();
        let caret = message.selection().1;
        let mut found: Vec<(usize, usize, Source)> = tokens(&text)
            .filter(|&(_, end)| ends(&text, end))
            .filter(|&(start, end)| self.unattached_token(start, end))
            .filter_map(|(start, end)| match read_in(&text[start + 1..end]) {
                Some(Reading::Ready { source, .. }) => Some((start, end, source)),
                _ => None,
            })
            .collect();
        if found.is_empty() {
            return false;
        }
        // folders are given in reading order, so the first reference to a
        // name keeps it
        let mut pending: Vec<Source> = Vec::new();
        for (_, _, source) in &mut found {
            source.name = self.folder_for(source, &pending);
            pending.push(source.clone());
        }
        let mut caret_after = caret;
        // from the last, so the earlier ranges still hold
        for (start, end, source) in found.into_iter().rev() {
            let label = source.label.clone();
            if end <= caret {
                caret_after = caret_after + label.len() - (end - start);
            }
            self.replace(message, start..end, &label);
            self.pills.push(Pill {
                id: self.next_id,
                range: start..start + label.len(),
                source,
            });
            self.next_id += 1;
        }
        self.pills.sort_by_key(|p| p.range.start);
        let len = message.text().len();
        message.select(caret_after.min(len), caret_after.min(len));
        true
    }

    /// What Start refuses: every `@` word that does not read, wherever the
    /// caret is, in the draft as it is now. Scanned once per text revision
    /// and kept-as-text set, not on every frame.
    pub(crate) fn unresolved_all(&mut self, message: &TextFieldState) -> &[Range<usize>] {
        if self.literal_prompt() {
            return &[];
        }
        let key = (message.revision(), self.literal.len());
        if self.scan.as_ref().is_none_or(|(at, _)| *at != key) {
            let text = message.text();
            let found = tokens(text)
                .filter(|&(start, end)| self.unattached_token(start, end))
                .filter(|&(start, end)| {
                    matches!(
                        read_in(&text[start + 1..end]),
                        Some(Reading::Partial { .. } | Reading::Wrong(_))
                    )
                })
                .map(|(start, end)| start..end)
                .collect();
            self.scan = Some((key, found));
        }
        self.scan
            .as_ref()
            .map_or(&[], |(_, found)| found.as_slice())
    }

    /// The tokens drawn red: those that do not read, leaving out the one
    /// being typed.
    pub(crate) fn unresolved(
        &mut self,
        message: &TextFieldState,
    ) -> impl Iterator<Item = &Range<usize>> {
        let caret = message.selection().1;
        self.unresolved_all(message)
            .iter()
            .filter(move |r| !(r.start < caret && caret <= r.end))
    }

    /// The reading of the token under the caret, if it is one this field
    /// reads, with the token after `@`. Read once per text revision and
    /// caret, not on every frame.
    pub(crate) fn reading<'m>(
        &mut self,
        message: &'m TextFieldState,
    ) -> Option<(&'m str, &Reading)> {
        let key = (
            message.revision(),
            message.selection().1,
            self.literal.len(),
        );
        if self.caret_read.as_ref().is_none_or(|(at, _)| *at != key) {
            let read = reading_of(message, self);
            self.caret_read = Some((key, read));
        }
        let (_, read) = self.caret_read.as_ref()?;
        let (range, reading) = read.as_ref()?;
        Some((&message.text()[range.clone()], reading))
    }

    /// Draws the pills in a quiet link tint and the tokens that do not
    /// read in the danger tint, under their words.
    pub(crate) fn paint_marks(&mut self, message: &mut TextFieldState) {
        let caret = message.selection().1;
        self.unresolved_all(message);
        let broken = self.scan.as_ref().map_or(&[][..], |(_, found)| found);
        self.painted.clear();
        self.painted.extend(
            self.pills
                .iter()
                .map(|p| (p.range.clone(), tint(role::BLUE, 48))),
        );
        self.painted.extend(
            broken
                .iter()
                .filter(|r| !(r.start < caret && caret <= r.end))
                .map(|r| (r.clone(), tint(role::DANGER, 48))),
        );
        message.set_marks(&self.painted, radius::SMALL);
    }

    /// The keys hook for the message's field, before it is declared.
    pub(crate) fn keys(&mut self, message: &TextFieldState) -> StripKeys<'_> {
        let takes_tab = matches!(self.reading(message), Some((_, Reading::Ready { .. })));
        StripKeys {
            read_at: (message.revision(), message.selection().1, takes_tab),
            refs: self,
            region: None,
        }
    }

    /// After a click on the message, a caret inside a pill selects the
    /// pill and opens its editor; true when it did. The caller says it was
    /// a click: an arrow key can leave the caret there too.
    pub(crate) fn open_clicked_pill(&mut self, message: &mut TextFieldState) -> bool {
        let (anchor, caret) = message.selection();
        if anchor != caret {
            return false;
        }
        let Some(pill) = self
            .pills
            .iter()
            .find(|p| p.range.start < caret && caret < p.range.end)
            .cloned()
        else {
            return false;
        };
        message.select(pill.range.start, pill.range.end);
        self.open_pill(pill.id);
        true
    }

    /// Whether the message says nothing but its pills: then it is not
    /// sent as a first message, the sources alone start the session.
    pub(crate) fn only_pills(&self, message: &TextFieldState) -> bool {
        let text = message.text();
        let mut at = 0;
        for pill in &self.pills {
            if !text[at..pill.range.start.min(text.len())].trim().is_empty() {
                return false;
            }
            at = pill.range.end.min(text.len());
        }
        text[at..].trim().is_empty()
    }

    /// The inputs the pills' sources become, each source once.
    pub(crate) fn inputs(&self) -> Vec<ev_protocol::VolumeInput> {
        if let Some(items) = &self.recovered {
            return items.iter().map(|(_, s)| s.input()).collect();
        }
        let mut seen: Vec<&Source> = Vec::new();
        let mut inputs = Vec::new();
        for pill in &self.pills {
            if seen.iter().any(|s| s.same_as(&pill.source)) {
                continue;
            }
            seen.push(&pill.source);
            inputs.push(pill.source.input());
        }
        inputs
    }
}

pub(crate) const ATTACHMENTS: Id = Id::new("attachments");

pub(crate) fn attachment_button(id: u64) -> Id {
    Id::new("attachment").with(id)
}

/// Separate controls: their IDs have no positions in the message field.
pub(crate) fn attachments(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, refs: &mut Refs) {
    let Some(items) = &refs.recovered else { return };
    ui.label(
        ATTACHMENTS,
        "Sources · @ words in the message stay text",
        &styles.small,
        true,
    );
    let mut clicked = None;
    for (id, source) in items {
        if button(
            ui,
            styles,
            Some(marks),
            attachment_button(*id),
            Button::new(ButtonKind::Secondary, &source.name).icon(source.kind.icon()),
        ) {
            clicked = Some(*id);
        }
    }
    if let Some(id) = clicked {
        refs.open_pill(id);
    }
}

fn source_heading(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, source: &Source) {
    icons::declare(
        ui,
        marks,
        Id::new("i"),
        source.kind.icon(),
        icon::ROW,
        role::BLUE,
    );
    ui.label(Id::new("label"), &source.label, &styles.ui_medium, false);
    ui.label(
        Id::new("from"),
        &source.detail,
        &ink(&styles.label, role::TEXT_2),
        false,
    );
}

/// The editor of the open pill, under the message: where the source
/// comes from, its folder name, a repository's branch, Done and Remove.
/// It takes focus; Enter applies, Escape closes, both return to the text.
pub(crate) fn editor(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    refs: &mut Refs,
    message: &mut TextFieldState,
) {
    let Some(source) = refs.open.and_then(|id| refs.source(id)).cloned() else {
        return;
    };
    let panel = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(space::S8))
        .gap(space::S4)
        .radius(radius::BLOCK)
        .fill(Paint::indexed(role::FILL_1));
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let field = small_field(ui, styles);
    let mut done = false;
    let mut remove = false;
    let mut close = false;
    let focus = std::mem::take(&mut refs.focus_editor) && ui.focus_requests_allowed();
    let recovered = refs.literal_prompt();
    ui.container(Id::new("editor"), &panel, |ui| {
        let mut origin = |ui: &mut Ui| source_heading(ui, styles, marks, &source);
        // Keep long endpoints from pushing the recovered source's Remove off screen.
        if recovered {
            ui.container(Id::new("origin"), &row, &mut origin);
        }
        ui.container(Id::new("row"), &row, |ui| {
            if !recovered {
                origin(ui);
                ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
            }
            let width = if recovered {
                Sizing::grow_between(0.0, 140.0)
            } else {
                Sizing::Fixed(140.0)
            };
            let w = Style::row().size(width, Sizing::FIT);
            ui.container(Id::new("name-box"), &w, |ui| {
                if focus {
                    ui.focus(Id::new("name"));
                }
                let r = ui.text_field(Id::new("name"), &mut refs.name, "folder", &field);
                done |= r.submitted;
                close |= r.escaped;
            });
            if source.kind == Kind::Git {
                ui.container(Id::new("branch-box"), &w, |ui| {
                    let r = ui.text_field(
                        Id::new("branch"),
                        &mut refs.branch,
                        "default branch",
                        &field,
                    );
                    done |= r.submitted;
                    close |= r.escaped;
                });
            }
            done |= button(
                ui,
                styles,
                None,
                Id::new("done"),
                Button::new(ButtonKind::Secondary, "Done"),
            );
            remove = button(
                ui,
                styles,
                None,
                Id::new("remove"),
                Button::new(ButtonKind::Ghost, "Remove"),
            );
        });
        if let Some(why) = &refs.name_error {
            let line = Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges {
                left: icon::ROW + space::S8,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            });
            ui.container(Id::new("error"), &line, |ui| {
                ui.label(Id::new("l"), why, &ink(&styles.label, role::DANGER), true);
            });
        }
    });
    if remove {
        refs.remove_open(message);
    } else if done && !refs.apply() {
        // its reason shows in the next frame, not at the next key
        ui.request_frame();
    } else if close {
        refs.close_editor();
    }
}

/// A small fact: its label faint, its value in the second ink.
fn fact(ui: &mut Ui, styles: &Styles, id: Id, label: &str, value: &str) {
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::INLINE))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S4)
        .radius(radius::SMALL)
        .fill(Paint::indexed(role::FILL_1))
        .align(Align::Start, Align::Center);
    ui.container(id, &style, |ui| {
        ui.label(
            Id::new("k"),
            label,
            &ink(&styles.caption, role::TEXT_3),
            false,
        );
        ui.label(
            Id::new("v"),
            value,
            &ink(&styles.label, role::TEXT_2),
            false,
        );
    });
}

/// The legends' keys, as this system's keyboard marks them.
const ESC: &str = if cfg!(target_os = "macos") {
    "⎋"
} else {
    "esc"
};
const ATTACH: &str = if cfg!(target_os = "macos") {
    "space ⇥ ↩"
} else {
    "space tab \u{21b5}"
};

/// Keys and what they do, at the right of the strip: each key in a
/// small cap, its word after it.
fn keycaps(ui: &mut Ui, styles: &Styles, keys: &[(&str, &str)]) {
    ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
    let row = Style::row()
        .size(Sizing::FIT, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("keys"), &row, |ui| {
        for (at, (key, word)) in keys.iter().enumerate() {
            let pair = Style::row()
                .size(Sizing::FIT, Sizing::FIT)
                .gap(space::S4)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("k").with(at as u64), &pair, |ui| {
                let cap = Style::row()
                    .size(Sizing::FIT, Sizing::Fixed(16.0))
                    .padding(Edges::xy(space::S4, 0.0))
                    .radius(radius::SMALL)
                    .border(1.0, Paint::indexed(role::LINE_STRONG))
                    .align(Align::Center, Align::Center);
                ui.container(Id::new("cap"), &cap, |ui| {
                    ui.label(
                        Id::new("l"),
                        key,
                        &ink(&styles.caption, role::TEXT_2),
                        false,
                    );
                });
                ui.label(
                    Id::new("w"),
                    word,
                    &ink(&styles.caption, role::TEXT_3),
                    false,
                );
            });
        }
    });
}

/// What the token under the caret means, said under the message.
#[allow(clippy::too_many_lines)] // one declaration, top to bottom
pub(crate) fn strip(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    refs: &mut Refs,
    message: &mut TextFieldState,
) {
    let Some((token, reading)) = refs.reading(message) else {
        return;
    };
    let edge = match reading {
        Reading::Wrong(_) => role::DANGER,
        Reading::Ready { .. } => role::BLUE,
        Reading::Partial { .. } => role::LINE_STRONG,
    };
    let panel = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, space::S8))
        .gap(space::S4)
        .radius(radius::BLOCK)
        .fill(Paint::indexed(role::FILL_1))
        .border(1.0, tint(edge, 120));
    ui.container(Id::new("strip"), &panel, |ui| {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        match &reading {
            Reading::Partial { kind, what, expect } => {
                ui.container(Id::new("head"), &row, |ui| {
                    icons::declare(
                        ui,
                        marks,
                        Id::new("i"),
                        kind.icon(),
                        icon::ROW,
                        role::TEXT_2,
                    );
                    ui.label(Id::new("t"), what, &styles.ui_medium, false);
                    ui.label(
                        Id::new("x"),
                        &format!("\u{2014} needs {expect}"),
                        &ink(&styles.label, role::TEXT_2),
                        false,
                    );
                    keycaps(ui, styles, &[(ESC, "keep as text")]);
                });
            }
            Reading::Ready {
                source,
                title,
                detail,
                facts,
            } => {
                ui.container(Id::new("head"), &row, |ui| {
                    icons::declare(
                        ui,
                        marks,
                        Id::new("i"),
                        source.kind.icon(),
                        icon::ROW,
                        role::BLUE,
                    );
                    ui.label(Id::new("t"), title, &styles.ui_medium, false);
                    ui.label(Id::new("d"), detail, &ink(&styles.ui, role::TEXT_2), false);
                    keycaps(ui, styles, &[(ATTACH, "attach"), (ESC, "keep as text")]);
                });
                if !facts.is_empty() {
                    let line = Style::row()
                        .size(Sizing::GROW, Sizing::FIT)
                        .padding(Edges {
                            left: icon::ROW + space::S8,
                            right: 0.0,
                            top: 0.0,
                            bottom: 0.0,
                        })
                        .gap(space::S4)
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("facts"), &line, |ui| {
                        for (at, (label, value)) in facts.iter().enumerate() {
                            fact(ui, styles, Id::new("f").with(at as u64), label, value);
                        }
                    });
                }
            }
            Reading::Wrong(why) => {
                ui.container(Id::new("head"), &row, |ui| {
                    icons::declare(
                        ui,
                        marks,
                        Id::new("i"),
                        Icon::CircleAlert,
                        icon::ROW,
                        role::DANGER,
                    );
                    ui.label(
                        Id::new("t"),
                        &format!("@{token}"),
                        &ink(&styles.mono, role::TEXT),
                        false,
                    );
                    ui.label(Id::new("w"), why, &ink(&styles.label, role::DANGER), true);
                    keycaps(ui, styles, &[(ESC, "keep as text")]);
                });
            }
        }
    });
}

/// Two hooks on one field, in order: the first takes a key before the
/// second sees it, and the field keeps Tab when either wants it.
pub(crate) struct Both<'a, A, B>(pub &'a mut A, pub &'a mut B);

impl<A: ev_ui::TextFieldHook, B: ev_ui::TextFieldHook> ev_ui::TextFieldHook for Both<'_, A, B> {
    fn event(&mut self, at: usize, event: &Event, state: &mut TextFieldState) -> bool {
        self.0.event(at, event, state) || self.1.event(at, event, state)
    }

    fn wants_tabs(&mut self, state: &TextFieldState, style: bool) -> bool {
        // the style's claim is the second hook's to keep or decline (the
        // directory keys decline it while composing); the first adds its own
        let first = self.0.wants_tabs(state, false);
        let second = self.1.wants_tabs(state, style);
        first || second
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field with `text` typed and its references lifted, as Home's box.
    fn typed(text: &str) -> (Refs, TextFieldState) {
        let mut refs = Refs::default();
        let mut message = TextFieldState::default();
        message.insert(text);
        let region = refs.follow_edits(&message).expect("an edit");
        refs.lift(&mut message, region);
        (refs, message)
    }

    #[test]
    fn git_tokens_say_their_transport_and_folder() {
        let Some(Reading::Ready { facts, source, .. }) =
            read_in("git:https://github.com/cirocosta/ev")
        else {
            panic!("the Git URL reads");
        };
        assert_eq!(facts[0], ("transport", "https".into()));
        assert_eq!(source.name, "ev");
        for token in ["git:https://", "git:cirocosta/"] {
            assert!(matches!(read_in(token), Some(Reading::Partial { .. })));
        }
        assert!(matches!(read_in("git:ftp://x/y"), Some(Reading::Wrong(_))));
        let (refs, _) = typed("@fonts=git:git@github.com:cirocosta/ev-fonts#v2 @git:cirocosta/ev ");
        let ssh = &refs.pills[0].source;
        assert_eq!((ssh.name.as_str(), ssh.branch.as_str()), ("fonts", "v2"));
        assert_eq!(refs.pills[1].source.detail, "github.com/cirocosta/ev");
    }

    #[test]
    fn saved_references_require_disjoint_utf8_labels_and_valid_sources() {
        let Reading::Ready { source, .. } = read("acme/app") else {
            panic!("source")
        };
        let pill = Pill {
            id: 42,
            range: 3..6,
            source,
        };
        let text = "é app @raw";
        let literal = std::iter::once(7..11).collect::<Vec<_>>();
        let restored = Refs::from_saved(text, vec![pill.clone()], literal.clone()).unwrap();
        assert_eq!(restored.pills[0].id, 0);
        for range in [1..6, 3..3, 2..5, 7..12] {
            assert!(
                Refs::from_saved(
                    text,
                    vec![Pill {
                        range,
                        ..pill.clone()
                    }],
                    literal.clone()
                )
                .is_none()
            );
        }
        assert!(
            Refs::from_saved(text, vec![pill.clone(), pill.clone()], literal.clone()).is_none()
        );
        assert!(Refs::from_saved("@types/nodes", vec![], vec![0..11, 0..12]).is_none());
        for token in [
            "folder=git:https://github.com/acme/répo",
            "gh-pr:acme/app#32",
            "jira:https://example.test/jira/browse/APP-4",
        ] {
            let Reading::Ready { mut source, .. } = read(token) else {
                panic!("{token}")
            };
            assert!(source.valid_saved(), "{token}");
            if source.kind != Kind::Git {
                source.branch = "unexpected".into();
                assert!(!source.valid_saved());
            }
        }
        let source = &pill.source;
        for invalid in [
            Source {
                name: "../escape".into(),
                ..source.clone()
            },
            Source {
                url: "no-endpoint".into(),
                ..source.clone()
            },
            Source {
                commit: "short".into(),
                ..source.clone()
            },
            Source {
                branch: "foo\nbar".into(),
                ..source.clone()
            },
            Source {
                detail: "misleading".into(),
                ..source.clone()
            },
            Source {
                kind: Kind::Pull,
                ..source.clone()
            },
        ] {
            assert!(!invalid.valid_saved());
        }
    }

    #[test]
    fn pull_requests_read_by_shorthand_or_url() {
        let (refs, _) =
            typed("@gh-pr:cirocosta/ev#123 @gh-pr:https://github.com/cirocosta/ev/pull/7 ");
        let pr = &refs.pills[0].source;
        assert_eq!((pr.kind, pr.name.as_str()), (Kind::Pull, "pr-123"));
        assert_eq!(refs.pills[1].source.name, "pr-7");
        assert!(matches!(
            read_in("gh-pr:cirocosta/ev#"),
            Some(Reading::Partial { .. })
        ));
    }

    #[test]
    fn urls_and_shorthands_say_what_they_are() {
        let (refs, _) = typed(
            "@https://github.com/cirocosta/ev/pull/7 @gh:https://github.com/cirocosta/ev @https://acme.atlassian.net/browse/EV-9 @https://gitlab.com/team/tool.git ",
        );
        let [pr, github, jira, gitlab] = refs.pills.as_slice() else {
            panic!("all four sources were lifted");
        };
        assert_eq!(
            (pr.source.kind, pr.source.label.as_str()),
            (Kind::Pull, "ev#7")
        );
        assert_eq!(github.source.label, "ev");
        assert_eq!(jira.source.kind, Kind::Jira);
        assert_eq!(gitlab.source.detail, "gitlab.com/team/tool");
    }

    #[test]
    fn only_a_space_just_typed_attaches() {
        let (mut refs, mut message) = typed("see @gh:a/b");
        message.insert(" ");
        let region = refs.follow_edits(&message).unwrap();
        assert!(refs.lift(&mut message, region));
        assert_eq!(message.text(), "see b ");
        message.undo_step();
        assert_eq!(message.text(), "see @gh:a/b ");
        let region = refs.follow_edits(&message).unwrap();
        assert!(!refs.lift(&mut message, region));
        assert_eq!(refs.pills.len(), 0);

        let (mut refs, mut message) = typed("ping @types/node");
        refs.literal.push(5..16);
        message.insert(" ");
        let region = refs.follow_edits(&message).unwrap();
        assert!(!refs.lift(&mut message, region));
        assert_eq!(refs.unresolved(&message).count(), 0);
    }

    #[test]
    fn pills_follow_edits_around_them_and_break_inside() {
        let (mut refs, mut message) =
            typed("see @gh:a/core and @jira:https://acme.atlassian.net/browse/EV-1 now");
        assert_eq!(message.text(), "see core and EV-1 now");
        message.set_text("please see core and EV-1 now");
        refs.follow_edits(&message);
        assert_eq!(refs.pills[0].range, 11..15);
        assert_eq!(refs.pills[1].range, 20..24);
        message.set_text("please see  and EV-1 now");
        refs.follow_edits(&message);
        assert_eq!(refs.pills.len(), 1);
        assert_eq!(refs.pills[0].range, 16..20);
    }

    #[test]
    fn a_finished_token_becomes_a_pill_in_place() {
        let (refs, message) = typed("in @gh:cirocosta/ev issue 12");
        assert_eq!(message.text(), "in ev issue 12");
        assert_eq!(refs.pills.len(), 1);
        assert_eq!(refs.pills[0].range, 3..5);
        assert_eq!(refs.pills[0].source.detail, "github.com/cirocosta/ev");
        let (mut refs, message) = typed("Review @gh-pr:cirocosta/ev#tip and @gh:a/b");
        assert_eq!(refs.pills.len(), 0);
        assert!(refs.unresolved(&message).eq([&(7..30)]));
    }

    #[test]
    fn pasted_sources_get_separate_undo_steps() {
        let tokens = "see @gh:a/core @gh:b/leaf ";
        let (mut refs, mut message) = typed(tokens);
        assert_eq!(message.text(), "see core leaf ");
        for _ in 0..2 {
            message.undo_step();
            refs.follow_edits(&message);
        }
        assert_eq!(message.text(), tokens);
        assert_eq!(refs.pills.len(), 0);
        for _ in 0..2 {
            message.redo_step();
            refs.follow_edits(&message);
        }
        assert_eq!(message.text(), "see core leaf ");
        assert_eq!(refs.pills.len(), 2);
    }

    #[test]
    fn the_same_source_twice_shares_a_folder_and_names_do_not_collide() {
        let (refs, _) = typed("@gh:a/tool and @gh:a/tool then @gh:b/tool ok");
        let names: Vec<_> = refs.pills.iter().map(|p| p.source.name.as_str()).collect();
        assert_eq!(names, ["tool", "tool", "b-tool"]);
    }

    #[test]
    fn the_editor_renames_the_folder_and_refuses_bad_names() {
        let (mut refs, mut message) =
            typed("in @gh:cirocosta/core and @jira:https://acme.atlassian.net/browse/EV-2 ok");
        let (core, ticket) = (refs.pills[0].id, refs.pills[1].id);
        refs.open_pill(core);
        refs.name.set_text("bad name");
        assert!(!refs.apply());
        assert!(refs.name_error.is_some());
        refs.name.set_text("EV-2");
        assert!(!refs.apply(), "the ticket has that folder");
        refs.name.set_text("engine");
        assert!(refs.apply());
        assert_eq!(message.text(), "in core and EV-2 ok");
        assert_eq!(refs.pill(core).unwrap().source.name, "engine");
        refs.open_pill(ticket);
        refs.remove_open(&mut message);
        assert_eq!(message.text(), "in core and ok");
    }

    #[test]
    fn the_caret_finds_its_token() {
        let (_, message) = typed("see @gh:a/b now");
        // the typed field has already lifted the reference; the raw token
        // is found only when the caret is inside it.
        assert_eq!(message.text(), "see b now");
        let text = "see @gh:a/b now";
        assert_eq!(token_at(text, 7), Some((4, 11)));
        assert_eq!(token_at(text, 2), None);
    }

    #[test]
    fn two_tickets_or_pull_requests_on_one_host_are_two_sources() {
        for (first, second) in [
            (
                "https://acme.atlassian.net/browse/EV-1",
                "https://acme.atlassian.net/browse/EV-2",
            ),
            (
                "https://git.acme.dev/acme/app/pull/1",
                "https://git.other.dev/acme/app/pull/1",
            ),
        ] {
            let (refs, _) = typed(&format!("see @{first} and @{second} "));
            assert_eq!(refs.pills.len(), 2, "{first} {second}");
            let inputs = refs.inputs();
            assert_eq!(inputs.len(), 2, "both are sent: {first} {second}");
            assert_ne!(inputs[0].name, inputs[1].name, "{first} {second}");
        }
        // one repository by two endpoints is two checkouts
        let (refs, _) = typed(
            "see @web=git:https://git.example.test/team/app.git and \
             @ssh=git:git@git.example.test:team/app.git ",
        );
        let inputs = refs.inputs();
        let got: Vec<_> = inputs
            .iter()
            .map(|i| (i.name.as_str(), i.repository.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("web", "https://git.example.test/team/app.git"),
                ("ssh", "git@git.example.test:team/app.git")
            ]
        );
        // github's short form and its exact address are one checkout
        let (refs, _) = typed("see @acme/app and @git:https://github.com/acme/app.git ");
        assert_eq!(refs.inputs().len(), 1);
        // the same ticket twice is still one source
        let (refs, _) = typed(
            "see @jira:https://acme.atlassian.net/browse/EV-1 and @https://acme.atlassian.net/browse/EV-1 ",
        );
        assert_eq!(refs.inputs().len(), 1);
    }

    #[test]
    fn undo_and_redo_keep_a_pill_whose_label_is_not_its_tokens_tail() {
        for (token, label) in [
            ("@cirocosta/ev#main", "ev"),
            ("@https://github.com/o/r/pull/12", "r#12"),
            ("@fonts=git:https://example.com/f.git#v2", "f"),
        ] {
            let (mut refs, mut message) = typed(&format!("see {token} "));
            assert_eq!(message.text(), format!("see {label} "), "{token}");
            assert_eq!(refs.pills.len(), 1, "{token}");
            message.undo_step();
            refs.follow_edits(&message);
            assert_eq!(message.text(), format!("see {token} "), "{token}");
            assert!(refs.pills.is_empty(), "{token}: the token is words again");
            message.redo_step();
            refs.follow_edits(&message);
            assert_eq!(refs.pills.len(), 1, "{token}: the redo brings the pill");
            assert_eq!(refs.pills[0].source.label, label);
        }
    }

    #[test]
    fn undoing_a_lift_turns_back_a_pill_whose_branch_was_changed() {
        let (mut refs, mut message) = typed("see @acme/app ");
        assert_eq!(refs.pills.len(), 1);
        refs.pills[0].source.branch = "dev".into();
        message.undo_step();
        refs.follow_edits(&message);
        assert_eq!(message.text(), "see @acme/app ");
        assert!(refs.pills.is_empty(), "the token is words again");
    }

    #[test]
    fn a_rejoined_field_is_read_afresh() {
        let mut refs = Refs::default();
        let mut first = TextFieldState::default();
        first.set_text("@acme/app");
        refs.rejoin(&first);
        assert_eq!(
            refs.reading(&first).map(|(token, _)| token),
            Some("acme/app")
        );
        // another field at the same revision and caret
        let mut second = TextFieldState::default();
        second.set_text("@acme/lib");
        refs.rejoin(&second);
        let Some((token, Reading::Ready { source, .. })) = refs.reading(&second) else {
            panic!("reads");
        };
        assert_eq!(
            (token, source.detail.as_str()),
            ("acme/lib", "github.com/acme/lib")
        );
    }

    #[test]
    fn an_at_typed_before_a_pill_leaves_it_a_pill() {
        let (mut refs, mut message) = typed("see @acme/app ");
        assert_eq!(message.text(), "see app ");
        message.select(4, 4);
        message.insert("@");
        refs.follow_edits(&message);
        assert_eq!(refs.pills.len(), 1, "an @ is no undo");
        // an unrelated edit after it, undone and redone, leaves the pill
        let (id, source) = (refs.pills[0].id, refs.pills[0].source.clone());
        let end = message.text().len();
        message.select(end, end);
        message.insert("x");
        refs.follow_edits(&message);
        assert_eq!(message.text(), "see @app x");
        message.undo_step();
        refs.follow_edits(&message);
        assert_eq!(message.text(), "see @app ");
        assert_eq!(refs.pills.len(), 1, "undoing x keeps the pill");
        message.redo_step();
        refs.follow_edits(&message);
        assert_eq!(refs.pills.len(), 1, "redoing x keeps the pill");
        assert_eq!(refs.pills[0].id, id);
        assert_eq!(refs.pills[0].source, source);
    }

    #[test]
    fn a_pasted_pull_request_url_reads_past_its_number() {
        for url in [
            "gh-pr:https://github.com/acme/app/pull/12/files",
            "gh-pr:https://github.com/acme/app/pull/12?w=1",
            "gh-pr:https://github.com/acme/app/pull/12#discussion_r1",
        ] {
            let Reading::Ready { source, .. } = read(url) else {
                panic!("{url} reads");
            };
            assert_eq!(source.url, "https://github.com/acme/app/pull/12", "{url}");
        }
        for (url, canonical) in [
            (
                "http://github.com/acme/app/pull/12/files",
                "https://github.com/acme/app/pull/12",
            ),
            (
                "https://git.acme.dev/acme/app/pull/12?w=1",
                "https://git.acme.dev/acme/app/pull/12",
            ),
            (
                "https://git.acme.dev/acme/app/pull/12#discussion_r1",
                "https://git.acme.dev/acme/app/pull/12",
            ),
        ] {
            let Reading::Ready { source, .. } = read(url) else {
                panic!("{url} reads");
            };
            assert_eq!(source.url, canonical, "{url}");
        }
        for url in [
            "https://github.com/acme/app/pull/12oops",
            "https://git.acme.dev/acme/app/pull/12oops",
        ] {
            assert!(matches!(read(url), Reading::Wrong(_)), "{url}");
        }
        // the short form keeps its strict number
        assert!(matches!(read("gh-pr:acme/app#tip"), Reading::Wrong(_)));
    }

    #[test]
    fn a_sources_token_reads_back_as_that_source() {
        for typed in [
            "git:https://github.com/acme/app.git#123",
            "git:https://github.com/acme/app.git#main",
            "acme/app#dev",
            "acme/app",
            "acme/app#7",
            "code=git:https://github.com/acme/app.git#123",
            "git:https://github.com/acme/app",
        ] {
            let Reading::Ready { source, .. } = read(typed) else {
                panic!("{typed} reads");
            };
            let token = source.token();
            let Reading::Ready { source: back, .. } = read(&token) else {
                panic!("{typed}: {token} reads");
            };
            assert!(back.same_as(&source), "{typed}: {token}");
            assert_eq!(back.url, source.url, "{typed}: {token}");
            assert_eq!(back.name, source.name, "{typed}: {token}");
        }
        // old spellings are still repaired when reading a saved recent
        for token in ["app=acme/app#123", "app=repo:acme/app#123"] {
            assert_eq!(
                repository_token(token, "https://github.com/acme/app.git"),
                "app=git:https://github.com/acme/app.git#123"
            );
        }
        assert_eq!(
            repository_token("acme/app#dev", "https://github.com/acme/app.git"),
            "acme/app#dev"
        );
    }

    #[test]
    fn an_inline_jira_ticket_needs_its_site() {
        assert!(matches!(
            read_in("jira:ev-212"),
            Some(Reading::Partial {
                expect: "the ticket's browse URL",
                ..
            })
        ));
        let (refs, message) = typed("see @jira:https://acme.atlassian.net/browse/ev-212 ");
        assert_eq!(message.text(), "see EV-212 ");
        assert_eq!(refs.pills[0].source.name, "EV-212");
    }

    #[test]
    fn a_jira_url_on_http_keeps_one_scheme() {
        let Reading::Ready { source, .. } = read("jira:http://acme.atlassian.net/browse/EV-1")
        else {
            panic!("reads");
        };
        assert!(!source.url.contains("http://"), "{}", source.url);
    }

    #[test]
    fn a_jira_link_reads_as_jira_copies_it() {
        for (tail, key) in [
            ("EV-1?atlOrigin=eyJpIjoiYSJ9", "EV-1"),
            ("EV-1?focusedCommentId=10#comment-10", "EV-1"),
            ("EV-1/", "EV-1"),
            ("EV_WEB-1", "EV_WEB-1"),
        ] {
            let token = format!("https://acme.atlassian.net/browse/{tail}");
            let Reading::Ready { source, .. } = read(&token) else {
                panic!("{token} reads");
            };
            let url = format!("https://acme.atlassian.net/browse/{key}");
            assert_eq!((source.name.as_str(), source.url), (key, url));
        }
        assert!(matches!(
            read("https://acme.atlassian.net/browse/EV-1x"),
            Reading::Partial { .. }
        ));
    }

    #[test]
    fn a_github_page_is_not_a_repository() {
        for page in ["issues/5", "tree/main", "blob/main/README.md", "pulls"] {
            let token = format!("https://github.com/acme/app/{page}");
            assert!(matches!(read(&token), Reading::Wrong(_)), "{token}");
        }
        // a host name has no case; the owner and the name keep theirs
        let Reading::Wrong(why) = read("https://GitHub.com/Acme/App/tree/Main") else {
            panic!("a page is not a repository");
        };
        assert!(why.contains("Main\u{201d} is a page of Acme/App:"), "{why}");
        for (token, name) in [
            ("https://GitHub.com/Acme/App?tab=readme-ov-file", "App"),
            ("gh:https://GITHUB.COM/Acme/App", "App"),
            ("https://GitHub.com/Acme/App/pull/12", "pr-12"),
        ] {
            let Reading::Ready { source, title, .. } = read(token) else {
                panic!("{token} reads");
            };
            assert_eq!((source.name.as_str(), source.branch.as_str()), (name, ""));
            assert!(source.url.contains("/Acme/App"), "{}", source.url);
            assert!(
                name == "App" || title == "GitHub pull request #12",
                "{title}"
            );
        }
        // only the host itself is GitHub
        assert!(matches!(
            read("https://github.com.example/acme/app/tree"),
            Reading::Ready { .. }
        ));
        // the address of a repository's front page still names it
        for token in [
            "https://github.com/acme/app?tab=readme-ov-file",
            "https://github.com/acme/app?tab=readme-ov-file#install",
            "https://github.com/acme/app/",
        ] {
            let Reading::Ready { source, .. } = read(token) else {
                panic!("{token} reads");
            };
            assert_eq!((source.name.as_str(), source.branch.as_str()), ("app", ""));
        }
        // other hosts nest their groups as deep as they like
        assert!(matches!(
            read("https://gitlab.com/team/sub/app"),
            Reading::Ready { .. }
        ));
    }

    #[test]
    fn a_source_whose_folder_the_server_refuses_does_not_read() {
        // a bare root path infers no folder; a name fixes it
        assert!(matches!(read("git:/"), Reading::Wrong(_)));
        assert!(matches!(read("root=git:/"), Reading::Ready { .. }));
        let long = format!("gh:acme/{}", "r".repeat(65));
        assert!(matches!(read(&long), Reading::Wrong(_)));
        assert!(matches!(read("gh:acme/app"), Reading::Ready { .. }));
    }

    #[test]
    fn a_pill_after_a_wide_space_follows_edits_without_panicking() {
        for space in ['\u{a0}', '\u{3000}'] {
            let mut refs = Refs::default();
            let mut message = TextFieldState::default();
            message.set_text(&format!("see{space}@acme/app "));
            let region = refs.follow_edits(&message).expect("an edit");
            assert!(refs.lift(&mut message, region));
            assert_eq!(message.text(), format!("see{space}app "));
            // an edit before the pill walks back over the wide space
            message.select(0, 0);
            message.insert("x");
            refs.follow_edits(&message);
            assert_eq!(refs.pills.len(), 1, "{space:?}");
            assert_eq!(
                word_start(message.text(), refs.pills[0].range.start),
                refs.pills[0].range.start
            );
        }
    }
}
