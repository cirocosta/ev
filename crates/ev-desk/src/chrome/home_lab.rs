//! A synthetic take on Home's new-session page, for the showcase: one
//! composer card whose `@` tokens are read as they are typed. Real
//! widgets, local state, no requests.
//!
//! The grammar of a token, after `@`:
//!
//! ```text
//! [name=]git:URL[#branch[#commit]]   any Git URL: https, ssh, or a path
//! [name=]gh:OWNER/REPO[#branch]      a GitHub repository (alias repo:)
//! [name=]gh-pr:OWNER/REPO#N          a GitHub pull request, or its URL
//! [name=]jira:KEY-N                  a Jira ticket, or its browse URL
//! dir:PATH  project:NAME  machine:NAME   where the session runs
//! ```
//!
//! While the caret is in a token, a strip under the message says what
//! it means, what it still needs, or why it cannot be read. A finished
//! token (a space after it) that reads leaves the text as a chip.

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState};
use std::ops::Range;

use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::controls::{Button, IconButton, Kind as ButtonKind, button, field_edge, icon_button};
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, Type, height, icon, radius, role, scale, space};

const MODELS: [&str; 3] = ["gpt-6.2-sol", "gpt-6.2-terra", "claude-opus-5-5"];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const ACCESS: [&str; 3] = ["Ask first", "Workspace write", "Full access"];
/// Where `jira:KEY-N` points without a host: the configured site.
const JIRA_SITE: &str = "acme.atlassian.net";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Machine,
    Project,
    Directory,
    Git,
    Pull,
    Jira,
}

impl Kind {
    fn icon(self) -> Icon {
        match self {
            Kind::Machine => Icon::Server,
            Kind::Project | Kind::Directory => Icon::Folder,
            Kind::Git => Icon::GitFork,
            Kind::Pull => Icon::FilePen,
            Kind::Jira => Icon::Bookmark,
        }
    }

    /// Where the session runs, one of each; the rest are copied sources.
    fn is_place(self) -> bool {
        matches!(self, Kind::Machine | Kind::Project | Kind::Directory)
    }
}

/// The prefixes, with what they are and an example, for the menu a bare
/// `@` opens.
const PREFIXES: [(&str, Kind, &str, &str); 7] = [
    (
        "gh:",
        Kind::Git,
        "GitHub repository, or just OWNER/REPO",
        "@cirocosta/ev-fonts",
    ),
    (
        "gh-pr:",
        Kind::Pull,
        "GitHub pull request, or OWNER/REPO#123",
        "@cirocosta/ev#123",
    ),
    (
        "jira:",
        Kind::Jira,
        "Jira ticket, with its description and comments",
        "@jira:EV-212",
    ),
    (
        "git:",
        Kind::Git,
        "Any Git repository: https, ssh or a path",
        "@git:git@host:team/repo",
    ),
    (
        "project:",
        Kind::Project,
        "Run in a configured project",
        "@project:ev",
    ),
    (
        "dir:",
        Kind::Directory,
        "Run in a directory of the machine",
        "@dir:~/dev/ev",
    ),
    (
        "machine:",
        Kind::Machine,
        "Run on another machine",
        "@machine:xps",
    ),
];

/// How many prefixes a bare `@` lists: the sources. The places follow
/// once their first letter is typed.
const SOURCE_KINDS: usize = 4;

#[derive(Clone, Debug, PartialEq)]
struct Source {
    kind: Kind,
    /// The folder the session sees it under, or the place's name.
    name: String,
    /// Where it comes from, short.
    detail: String,
    /// The branch of a repository; empty means the remote's default.
    branch: String,
    /// What a pill says in the text: the repository, `repo#123`, the key.
    label: String,
}

impl Source {
    fn new(kind: Kind, name: &str, detail: &str, branch: &str) -> Self {
        Self {
            kind,
            name: name.into(),
            detail: detail.into(),
            branch: branch.into(),
            label: name.into(),
        }
    }

    fn labeled(self, label: &str) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    /// The same thing referenced twice is one source.
    fn same_as(&self, other: &Source) -> bool {
        self.kind == other.kind && self.detail == other.detail && self.branch == other.branch
    }

    fn removable(&self) -> bool {
        self.kind != Kind::Machine
    }
}

/// What a token means, as far as it is typed.
#[derive(Debug, PartialEq)]
enum Reading {
    /// A bare `@` or the start of a prefix: the prefixes that fit.
    Prefixes(Vec<usize>),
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

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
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

/// Reads `token`, the text after `@` up to the next space.
#[allow(clippy::too_many_lines)] // one grammar, one kind per arm
fn read(token: &str) -> Reading {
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
        return if spec.contains("github.com/") && spec.contains("/pull/") {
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
        let fits: Vec<usize> = PREFIXES
            .iter()
            .enumerate()
            .filter(|(at, (p, ..))| p.starts_with(spec) && (!spec.is_empty() || *at < SOURCE_KINDS))
            .map(|(at, _)| at)
            .collect();
        // a word that is no kind may be a GitHub owner, or just a word
        return if fits.is_empty() {
            Reading::Partial {
                kind: Kind::Git,
                what: "GitHub repository",
                expect: "OWNER/REPO \u{b7} esc keeps it as text",
            }
        } else {
            Reading::Prefixes(fits)
        };
    };
    let folder = |inferred: &str| name.unwrap_or(inferred).to_owned();
    match prefix {
        "git" => {
            let mut parts = body.splitn(3, '#');
            let url = parts.next().unwrap_or_default();
            let branch = parts.next().unwrap_or_default();
            let commit = parts.next().unwrap_or_default();
            let partial = Reading::Partial {
                kind: Kind::Git,
                what: "Git repository",
                expect: "a URL: https://host/owner/repo, git@host:owner/repo or /path",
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
            if !commit.is_empty()
                && (commit.len() != 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()))
            {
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
            Reading::Ready {
                source: Source::new(Kind::Git, &folder, &shown, branch).labeled(&inferred),
                title: "Git repository".into(),
                detail: shown,
                facts,
            }
        }
        "gh" | "repo" => {
            let body = body.strip_prefix("https://github.com/").unwrap_or(body);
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
                        source: Source::new(Kind::Git, &folder, &shown, branch).labeled(repo_name),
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
            let body = body
                .strip_prefix("https://github.com/")
                .map_or_else(|| body.to_owned(), |rest| rest.replacen("/pull/", "#", 1));
            let partial = Reading::Partial {
                kind: Kind::Pull,
                what: "GitHub pull request",
                expect: "OWNER/REPO#NUMBER or the pull request's URL",
            };
            let Some((repo, number)) = body.split_once('#') else {
                return partial;
            };
            let Some((owner, repo_name)) = split_repo(repo) else {
                return partial;
            };
            if number.is_empty() {
                return Reading::Partial {
                    kind: Kind::Pull,
                    what: "GitHub pull request",
                    expect: "the pull request's number after #",
                };
            }
            if !number.chars().all(|c| c.is_ascii_digit()) {
                return Reading::Wrong(format!(
                    "\u{201c}{number}\u{201d} is not a pull request number"
                ));
            }
            let folder = folder(&format!("pr-{number}"));
            let shown = format!("github.com/{owner}/{repo_name}");
            Reading::Ready {
                source: Source::new(
                    Kind::Pull,
                    &folder,
                    &format!("{owner}/{repo_name} #{number}"),
                    "",
                )
                .labeled(&format!("{repo_name}#{number}")),
                title: format!("GitHub pull request #{number}"),
                detail: format!("of {shown}"),
                facts: vec![
                    ("checkout", "head of the PR".into()),
                    ("folder", format!("./{folder}")),
                ],
            }
        }
        "jira" => {
            let (site, key) = match body.split_once("/browse/") {
                Some((site, key)) => (
                    site.trim_start_matches("https://").to_owned(),
                    key.to_owned(),
                ),
                None => (JIRA_SITE.to_owned(), body.to_owned()),
            };
            let key = key.to_ascii_uppercase();
            let well_formed = key.split_once('-').is_some_and(|(project, n)| {
                !project.is_empty()
                    && project
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                    && !n.is_empty()
                    && n.chars().all(|c| c.is_ascii_digit())
            });
            if !well_formed {
                return Reading::Partial {
                    kind: Kind::Jira,
                    what: "Jira ticket",
                    expect: "a key like EV-212, or the ticket's browse URL",
                };
            }
            let folder = folder(&key);
            Reading::Ready {
                source: Source::new(Kind::Jira, &folder, &site, ""),
                title: format!("Jira ticket {key}"),
                detail: format!("on {site}"),
                facts: vec![("folder", format!("./{folder}"))],
            }
        }
        "project" | "dir" | "machine" => {
            let kind = match prefix {
                "project" => Kind::Project,
                "dir" => Kind::Directory,
                _ => Kind::Machine,
            };
            if body.is_empty() {
                return Reading::Partial {
                    kind,
                    what: match kind {
                        Kind::Project => "Project",
                        Kind::Directory => "Directory",
                        _ => "Machine",
                    },
                    expect: "its name; matches are listed as you type",
                };
            }
            let what = match kind {
                Kind::Project => "Runs in project",
                Kind::Directory => "Runs in directory",
                _ => "Runs on machine",
            };
            Reading::Ready {
                source: Source::new(kind, body, body, ""),
                title: format!("{what} {body}"),
                detail: "replaces the current one".into(),
                facts: Vec::new(),
            }
        }
        other => Reading::Wrong(format!(
            "\u{201c}{other}:\u{201d} is not a kind: try git:, gh:, gh-pr: or jira:"
        )),
    }
}

/// The `@` token the caret is in: its byte range, `@` included.
fn token_at(text: &str, caret: usize) -> Option<(usize, usize)> {
    let caret = caret.min(text.len());
    let start = text[..caret].rfind(char::is_whitespace).map_or(0, |at| {
        at + text[at..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[caret..]
        .find(char::is_whitespace)
        .map_or(text.len(), |at| caret + at);
    text[start..].starts_with('@').then_some((start, end))
}

/// The reading of the token under the caret of `field`, unless Escape
/// kept that token as plain text.
fn reading_of(field: &TextFieldState, literal: &[String]) -> Option<(String, Reading)> {
    let text = field.text();
    let (start, end) = token_at(text, field.selection().1)?;
    let token = &text[start + 1..end];
    if literal.iter().any(|kept| kept == token) {
        return None;
    }
    Some((token.to_owned(), read(token)))
}

/// Puts prefix `at` in the token under the caret, keeping a `name=`, as
/// one edit that undo takes back.
fn complete_in(field: &mut TextFieldState, at: usize) {
    let text = field.text().to_owned();
    let Some((start, end)) = token_at(&text, field.selection().1) else {
        return;
    };
    let token = &text[start + 1..end];
    let name = token.split_once('=').map(|(n, _)| n);
    let mut with = String::from("@");
    if let Some(name) = name {
        with.push_str(name);
        with.push('=');
    }
    with.push_str(PREFIXES[at].0);
    field.select(start, end);
    field.insert(&with);
}

/// Ends the token under the caret with a space, which attaches it.
fn end_token(field: &mut TextFieldState) {
    if let Some((_, end)) = token_at(field.text(), field.selection().1) {
        field.select(end, end);
        field.insert(" ");
    }
}

/// What the keys asked of the draft beyond the text.
#[derive(Default)]
struct Asked {
    /// Tab or Enter attached a ready token.
    attached: bool,
    /// Enter or Space on a selected pill: open its editor.
    open: Option<Range<usize>>,
    /// Escape on a token: keep it as plain text.
    kept: Option<String>,
}

/// The keys of the message, taken in order before the field sees them,
/// so focus stays in the field. A pill is one unit: an arrow onto it
/// selects it, Enter or Space then opens it, Backspace and Delete take it
/// whole, Shift extends over it. In a token, Up and Down move through the
/// prefix list, Tab and Enter insert the lit prefix or attach a ready
/// token, and Escape keeps the token as plain text.
struct StripKeys<'a> {
    pills: Vec<Range<usize>>,
    literal: &'a [String],
    pick: &'a mut usize,
    pick_for: &'a mut String,
    asked: Asked,
}

impl StripKeys<'_> {
    fn behind(&self, at: usize) -> Option<Range<usize>> {
        self.pills
            .iter()
            .find(|r| r.start < at && at <= r.end)
            .cloned()
    }

    fn ahead(&self, at: usize) -> Option<Range<usize>> {
        self.pills
            .iter()
            .find(|r| r.start <= at && at < r.end)
            .cloned()
    }

    fn pill_keys(&mut self, key: &ev_host::KeyEvent, state: &mut TextFieldState) -> bool {
        let m = key.modifiers;
        let (anchor, head) = state.selection();
        let (lo, hi) = (anchor.min(head), anchor.max(head));
        let whole = self
            .pills
            .iter()
            .find(|r| r.start == lo && r.end == hi)
            .cloned();
        if let Some(r) = whole
            && !m.shift()
        {
            match key.key {
                Key::Left => state.select(r.start, r.start),
                Key::Right | Key::Escape => state.select(r.end, r.end),
                Key::Enter | Key::Space => self.asked.open = Some(r),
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
        let Some((token, reading)) = reading_of(state, self.literal) else {
            return false;
        };
        if token != *self.pick_for {
            self.pick_for.clone_from(&token);
            *self.pick = 0;
        }
        match (key.key, &reading) {
            (Key::Up, Reading::Prefixes(fits)) => {
                *self.pick = (*self.pick + fits.len() - 1) % fits.len();
            }
            (Key::Down, Reading::Prefixes(fits)) => *self.pick = (*self.pick + 1) % fits.len(),
            (Key::Tab | Key::Enter, Reading::Prefixes(fits)) => {
                complete_in(state, fits[(*self.pick).min(fits.len() - 1)]);
            }
            (Key::Tab | Key::Enter, Reading::Ready { .. }) => {
                end_token(state);
                self.asked.attached = true;
            }
            (Key::Escape, _) => self.asked.kept = Some(token),
            _ => return false,
        }
        true
    }

    /// Tab belongs to the field only while it means insert or attach;
    /// asked after the frame's events, so a token typed this frame counts.
    fn wants_tabs(&mut self, state: &TextFieldState, _: bool) -> bool {
        matches!(
            reading_of(state, self.literal),
            Some((_, Reading::Prefixes(_) | Reading::Ready { .. }))
        )
    }
}

/// A source referenced inline: its label stands in the text, drawn as a
/// pill, at `range`. The id keeps an open editor on its pill while others
/// come and go.
#[derive(Clone, Debug, PartialEq)]
struct Pill {
    id: u64,
    range: Range<usize>,
    source: Source,
}

/// Moves `pills` for one edit that replaced `old[from..old_end]` with
/// `new_len` bytes: those after it shift, those it touched are dropped.
fn shift(pills: &mut Vec<Pill>, from: usize, old_end: usize, new_len: usize) {
    pills.retain_mut(|pill| {
        if pill.range.end <= from {
            return true;
        }
        if pill.range.start >= old_end {
            pill.range = pill.range.start + new_len - (old_end - from)
                ..pill.range.end + new_len - (old_end - from);
            return true;
        }
        false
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
fn tokens(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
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

/// One scene's local draft.
struct Draft {
    /// Where the session runs: the machine, the project or directory.
    chips: Vec<Source>,
    /// The sources, inline in the message.
    pills: Vec<Pill>,
    next_id: u64,
    message: TextFieldState,
    /// The message as the pills last knew it.
    known: String,
    /// The pill whose editor is open.
    open_pill: Option<u64>,
    name: TextFieldState,
    branch: TextFieldState,
    /// Why the editor's name was refused.
    repo_nameerror: Option<String>,
    focus_editor: bool,
    model: usize,
    effort: usize,
    access: usize,
    focus: bool,
    /// The chip a token just became, lit until the next edit.
    fresh: Option<usize>,
    /// The highlighted row of the prefix list, for the token `pick_for`.
    pick: usize,
    pick_for: String,
    /// Tokens Escape kept as plain text.
    literal: Vec<String>,
    /// What Start would send, once pressed.
    notice: Option<String>,
    /// The broken tokens of a text revision and kept-text count.
    scan: Option<Scan>,
}

impl Draft {
    fn new(text: &str) -> Self {
        let mut message = TextFieldState::default();
        message.set_text(text);
        message.select(text.len(), text.len());
        let mut draft = Self {
            chips: vec![
                Source::new(Kind::Machine, "local", "this Mac", ""),
                Source::new(Kind::Project, "ev", "~/dev/cirocosta/ev", ""),
            ],
            pills: Vec::new(),
            next_id: 0,
            message,
            known: text.to_owned(),
            open_pill: None,
            name: TextFieldState::default(),
            branch: TextFieldState::default(),
            repo_nameerror: None,
            focus_editor: false,
            model: 0,
            effort: 1,
            access: 2,
            focus: true,
            fresh: None,
            pick: 0,
            pick_for: String::new(),
            literal: Vec::new(),
            notice: None,
            scan: None,
        };
        draft.lift(0..text.len());
        draft
    }

    /// Replaces `range` of the message with `with` as one edit that undo
    /// takes back, moving the pills after it.
    fn replace(&mut self, range: Range<usize>, with: &str) {
        self.message.select(range.start, range.end);
        self.message.insert(with);
        shift(&mut self.pills, range.start, range.end, with.len());
        self.known = self.message.text().to_owned();
    }

    /// Moves the pills for what the field did to the text since, and
    /// returns where the new bytes are.
    fn follow_edits(&mut self) -> Option<Range<usize>> {
        let new = self.message.text();
        if new == self.known {
            return None;
        }
        let (from, old_end, new_len) = edit_between(&self.known, new);
        shift(&mut self.pills, from, old_end, new_len);
        // a pill that became the tail of an @ word (an undo bringing its
        // token back) is that token again
        self.pills.retain(|pill| {
            let word = new[..pill.range.start]
                .rfind(char::is_whitespace)
                .map_or(0, |at| at + 1);
            !(word < pill.range.start && new[word..].starts_with('@'))
        });
        if self
            .open_pill
            .is_some_and(|id| !self.pills.iter().any(|p| p.id == id))
        {
            self.open_pill = None;
        }
        self.known = new.to_owned();
        Some(from..from + new_len)
    }

    fn pill(&self, id: u64) -> Option<&Pill> {
        self.pills.iter().find(|p| p.id == id)
    }

    fn open_pill(&mut self, id: u64) {
        let Some(pill) = self.pill(id) else { return };
        let (name, branch) = (pill.source.name.clone(), pill.source.branch.clone());
        self.open_pill = Some(id);
        self.name.set_text(&name);
        self.branch.set_text(&branch);
        self.repo_nameerror = None;
        self.focus_editor = true;
    }

    fn close_editor(&mut self) {
        self.open_pill = None;
        self.repo_nameerror = None;
        self.focus = true;
    }

    /// Takes the editor's name and branch for its pill, and for every
    /// pill of the same source; refuses a bad or taken folder name.
    fn apply(&mut self) -> bool {
        let Some(id) = self.open_pill else {
            return true;
        };
        let Some(source) = self.pill(id).map(|p| p.source.clone()) else {
            return true;
        };
        if source.kind.is_place() {
            self.close_editor();
            return true;
        }
        let name = self.name.text().trim().to_owned();
        if !valid_name(&name) {
            self.repo_nameerror = Some(
                "A folder name is 1 to 64 letters, digits, dots, underscores or hyphens".into(),
            );
            return false;
        }
        if self.taken(&name, &source) {
            self.repo_nameerror = Some(format!("Another source is already ./{name}"));
            return false;
        }
        let branch = self.branch.text().trim().to_owned();
        for pill in &mut self.pills {
            if pill.source.same_as(&source) {
                pill.source.name.clone_from(&name);
                if pill.source.kind == Kind::Git {
                    pill.source.branch.clone_from(&branch);
                }
            }
        }
        self.close_editor();
        true
    }

    /// Whether folder `name` belongs to a source other than `source`,
    /// among the pills and the sources about to be.
    fn taken_with(&self, name: &str, source: &Source, pending: &[Source]) -> bool {
        self.taken(name, source) || pending.iter().any(|p| p.name == name && !p.same_as(source))
    }

    /// Whether folder `name` belongs to a source other than `source`.
    fn taken(&self, name: &str, source: &Source) -> bool {
        self.pills
            .iter()
            .filter(|p| !p.source.kind.is_place())
            .any(|p| p.source.name == name && !p.source.same_as(source))
            || self
                .places()
                .iter()
                .any(|c| c.kind == Kind::Project && c.name == name)
    }

    /// The folder for a new `source`: the one its earlier reference has,
    /// else its own name, made unique with its owner or a number.
    fn folder_for(&self, source: &Source, pending: &[Source]) -> String {
        let earlier = self
            .pills
            .iter()
            .map(|p| &p.source)
            .filter(|s| !s.kind.is_place())
            .chain(pending)
            .find(|s| s.same_as(source));
        if let Some(same) = earlier {
            return same.name.clone();
        }
        let free = |name: &str| !self.taken_with(name, source, pending);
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
    fn remove_open(&mut self) {
        let Some(range) = self
            .open_pill
            .and_then(|id| self.pill(id))
            .map(|p| p.range.clone())
        else {
            return;
        };
        let end = if self.message.text()[range.end..].starts_with(' ') {
            range.end + 1
        } else {
            range.end
        };
        self.replace(range.start..end, "");
        self.close_editor();
    }

    /// Where the session runs: the base chips, each replaced by the place
    /// pills of its kind in reading order, so the last one written wins.
    /// Derived from the text alone, undo and paste move it with the words.
    fn places(&self) -> Vec<Source> {
        let mut places = self.chips.clone();
        for pill in self.pills.iter().filter(|p| p.source.kind.is_place()) {
            let kind = pill.source.kind;
            let same = |c: &Source| {
                c.kind == kind
                    || matches!(
                        (c.kind, kind),
                        (Kind::Project, Kind::Directory) | (Kind::Directory, Kind::Project)
                    )
            };
            match places.iter().position(same) {
                Some(at) => places[at] = pill.source.clone(),
                None => places.insert(1.min(places.len()), pill.source.clone()),
            }
        }
        places
    }

    /// A token finished by a space typed or pasted in `region` becomes a
    /// pill in place, its label in the text; a place pill also sets where
    /// the session runs. Tokens that do not read, that Escape kept, or whose
    /// space was not just typed (as after an undo) stay as they are. Each
    /// change is its own edit, so undo turns a pill back into its token.
    fn lift(&mut self, region: Range<usize>) -> bool {
        let text = self.message.text().to_owned();
        let caret = self.message.selection().1;
        let mut found: Vec<(usize, usize, Source)> = tokens(&text)
            .filter(|&(_, end)| {
                text[end..].starts_with(char::is_whitespace)
                    && region.start <= end
                    && end < region.end
            })
            .filter(|&(start, end)| !self.literal.iter().any(|k| *k == text[start + 1..end]))
            .filter_map(|(start, end)| match read(&text[start + 1..end]) {
                Reading::Ready { source, .. } => Some((start, end, source)),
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
            if !source.kind.is_place() {
                source.name = self.folder_for(source, &pending);
                pending.push(source.clone());
            }
        }
        let mut caret_after = caret;
        // from the last, so the earlier ranges still hold
        for (start, end, source) in found.into_iter().rev() {
            let label = source.label.clone();
            if end <= caret {
                caret_after = caret_after + label.len() - (end - start);
            }
            self.replace(start..end, &label);
            self.pills.push(Pill {
                id: self.next_id,
                range: start..start + label.len(),
                source,
            });
            self.next_id += 1;
        }
        self.pills.sort_by_key(|p| p.range.start);
        let len = self.message.text().len();
        self.message
            .select(caret_after.min(len), caret_after.min(len));
        true
    }

    /// The `@` words that do not read, scanned once per text revision
    /// and kept-as-text set, not on every frame.
    fn broken(&mut self) -> &[Range<usize>] {
        let key = (self.message.revision(), self.literal.len());
        if self.scan.as_ref().is_none_or(|(at, _)| *at != key) {
            let text = self.message.text();
            let found = tokens(text)
                .filter(|&(start, end)| !self.literal.iter().any(|k| *k == text[start + 1..end]))
                .filter(|&(start, end)| {
                    matches!(
                        read(&text[start + 1..end]),
                        Reading::Partial { .. } | Reading::Wrong(_) | Reading::Prefixes(_)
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

    /// What Start refuses: every token that does not read, wherever the
    /// caret is, in the draft as it is now.
    fn unresolved_all(&mut self) -> Vec<Range<usize>> {
        self.broken().to_vec()
    }

    /// The tokens drawn red: those that do not read, leaving out the one
    /// being typed.
    fn unresolved(&mut self) -> Vec<Range<usize>> {
        let caret = self.message.selection().1;
        self.broken()
            .iter()
            .filter(|r| !(r.start < caret && caret <= r.end))
            .cloned()
            .collect()
    }

    /// The reading of the token under the caret, if it is in one.
    fn reading(&self) -> Option<(String, Reading)> {
        reading_of(&self.message, &self.literal)
    }

    /// Completes the token under the caret with prefix `at`.
    fn complete(&mut self, at: usize) {
        complete_in(&mut self.message, at);
        self.focus = true;
    }

    /// Starts a token for a place where the caret is: clicking a chip.
    fn retype(&mut self, prefix: &str) {
        let caret = self.message.selection().1;
        let text = self.message.text();
        let pad = caret > 0 && !text[..caret].ends_with(char::is_whitespace);
        self.message
            .insert(&format!("{}@{prefix}", if pad { " " } else { "" }));
        self.focus = true;
    }

    /// What Start sends: the message with its pills, and the places.
    fn summary(&self) -> String {
        let mut sources: Vec<String> = Vec::new();
        for pill in self.pills.iter().filter(|p| !p.source.kind.is_place()) {
            let line = format!("./{} \u{2190} {}", pill.source.name, pill.source.detail);
            if !sources.contains(&line) {
                sources.push(line);
            }
        }
        let places: Vec<String> = self.places().into_iter().map(|c| c.name).collect();
        format!(
            "on {} with {} source{}: {}",
            places.join(" in "),
            sources.len(),
            if sources.len() == 1 { "" } else { "s" },
            if sources.is_empty() {
                "none".into()
            } else {
                sources.join(", ")
            }
        )
    }
}

/// The scenes the showcase steps through, each with its draft's text.
const SCENES: [(&str, &str); 10] = [
    ("Prefixes", "Fix the flaky desk test from @"),
    ("Typing", "Review @gh-pr:cirocosta/ev#"),
    ("PR", "Review @gh-pr:cirocosta/ev#123"),
    (
        "SSH",
        "Port the glyph cache from @fonts=git:git@github.com:cirocosta/ev-fonts#v2",
    ),
    ("Jira", "Implement @jira:EV-212"),
    ("Mistake", "Review @gh-pr:cirocosta/ev#tip"),
    ("Attached", "Review @gh-pr:cirocosta/ev#123 "),
    (
        "Sentence",
        "In the repository @gh:cirocosta/ev find the issue that @jira:EV-212 describes and \
         fix it the way @gh-pr:cirocosta/ev#4127 started",
    ),
    ("Broken", "Review @gh-pr:cirocosta/ev#tip and ship it"),
    (
        "Editing",
        "Port the cache from @cirocosta/ev-fonts and ship it",
    ),
];

/// The scenes' drafts and which one shows.
pub(crate) struct Lab {
    pub(crate) variant: usize,
    drafts: Vec<Draft>,
}

impl Lab {
    pub(crate) fn new() -> Self {
        let mut drafts: Vec<Draft> = SCENES.iter().map(|(_, text)| Draft::new(text)).collect();
        // the editing scene shows its pill's editor open
        if let Some(draft) = drafts.get_mut(9)
            && let Some(id) = draft.pills.first().map(|p| p.id)
        {
            draft.open_pill(id);
        }
        Self { variant: 0, drafts }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>) {
        let page = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S16)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("home-lab"), &page, |ui| {
            let labels = SCENES.map(|(name, _)| name);
            if let Some(at) =
                super::controls::segmented(ui, styles, Id::new("scenes"), &labels, self.variant)
            {
                self.variant = at;
                self.drafts[at].focus = true;
            }
            let note = Style::row()
                .size(Sizing::grow_between(0.0, 640.0), Sizing::FIT)
                .align(Align::Center, Align::Center);
            ui.container(Id::new("note"), &note, |ui| {
                ui.label(
                    Id::new("l"),
                    "Type @ then OWNER/REPO, OWNER/REPO#123, jira:KEY or a URL. A space attaches it as a \
                     pill; esc keeps it as text; Cmd+Z undoes. Arrow onto a pill and press Enter \
                     to rename its folder or pick a branch.",
                    &styles.label,
                    true,
                );
            });
            let column = Style::column()
                .size(
                    Sizing::grow_between(0.0, scale::READING_MEASURE),
                    Sizing::FIT,
                )
                .padding(Edges {
                    left: 0.0,
                    right: 0.0,
                    top: space::S24,
                    bottom: space::S48,
                })
                .gap(space::S12);
            let draft = &mut self.drafts[self.variant];
            ui.container(Id::new("scene").with(self.variant as u64), &column, |ui| {
                heading(ui, styles);
                card(ui, styles, marks, draft);
            });
        });
    }
}

fn heading(ui: &mut Ui, styles: &Styles) {
    let style = TextStyle {
        font: styles.fonts.bold,
        size: Type::DISPLAY.size,
        line_height: Type::DISPLAY.line,
        ..styles.body
    };
    let row = Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges {
        left: space::S4,
        right: 0.0,
        top: 0.0,
        bottom: space::S4,
    });
    ui.container(Id::new("heading"), &row, |ui| {
        ui.label(Id::new("l"), "What would you like to do?", &style, false);
    });
}

fn ink(base: &TextStyle, slot: u8) -> TextStyle {
    TextStyle {
        paint: Paint::indexed(slot),
        ..*base
    }
}

fn tint(slot: u8, alpha: u8) -> Paint {
    Paint::Indexed {
        index: PaletteIndex(slot),
        alpha,
    }
}

/// A context chip: icon, name, a repository's branch in the faint ink.
/// Returns (clicked, remove clicked).
fn chip(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    id: Id,
    source: &Source,
    (on, fresh): (bool, bool),
) -> (bool, bool) {
    let node = ui.scoped(id);
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges {
            left: space::S8,
            right: if source.removable() {
                space::S2
            } else {
                space::S8
            },
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S4)
        .radius(radius::CONTROL)
        .fill(Paint::indexed(if on || ui.hovered() == Some(node) {
            role::FILL_2
        } else {
            role::FILL_1
        }))
        .align(Align::Start, Align::Center);
    if fresh {
        style = style.border(1.0, tint(role::BLUE, 160));
    }
    let mut remove = false;
    let clicked = ui
        .clickable(id, Role::Button, &source.name, &style, |ui, _| {
            icons::declare(
                ui,
                marks,
                Id::new("i"),
                source.kind.icon(),
                icon::SMALL,
                role::TEXT_2,
            );
            ui.label(Id::new("n"), &source.name, &styles.ui_medium, false);
            if source.kind == Kind::Git {
                let branch = if source.branch.is_empty() {
                    "default"
                } else {
                    &source.branch
                };
                ui.label(
                    Id::new("t"),
                    branch,
                    &ink(&styles.label, role::TEXT_3),
                    false,
                );
            }
            if source.removable() {
                remove = icon_button(
                    ui,
                    marks,
                    Id::new("x"),
                    "Remove",
                    Icon::X,
                    IconButton::INLINE,
                );
            }
        })
        .clicked();
    (clicked && !remove, remove)
}

/// A quiet setting with a chevron: the model, the effort, the access.
fn pill(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    id: Id,
    label: &str,
    lead: Option<Icon>,
    slot: u8,
) -> bool {
    let node = ui.scoped(id);
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S4)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if ui.hovered() == Some(node) {
        style = style.fill(Paint::indexed(role::FILL_1));
    }
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        if let Some(lead) = lead {
            icons::declare(ui, marks, Id::new("lead"), lead, icon::SMALL, slot);
        }
        ui.label(Id::new("l"), label, &ink(&styles.label, slot), false);
        icons::declare(
            ui,
            marks,
            Id::new("c"),
            Icon::ChevronDown,
            icon::SMALL,
            role::TEXT_3,
        );
    })
    .clicked()
}

/// The model, effort and access pills; a click steps each to its next
/// value, standing in for its menu.
fn settings(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let row = Style::row()
        .size(Sizing::FIT, Sizing::FIT)
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("settings"), &row, |ui| {
        if pill(
            ui,
            styles,
            marks,
            Id::new("model"),
            MODELS[draft.model],
            None,
            role::TEXT_2,
        ) {
            draft.model = (draft.model + 1) % MODELS.len();
        }
        if pill(
            ui,
            styles,
            marks,
            Id::new("effort"),
            EFFORTS[draft.effort],
            Some(Icon::Brain),
            role::TEXT_2,
        ) {
            draft.effort = (draft.effort + 1) % EFFORTS.len();
        }
        let full = draft.access == ACCESS.len() - 1;
        let slot = if full { role::DANGER } else { role::TEXT_2 };
        let lead = full.then_some(Icon::CircleAlert);
        if pill(
            ui,
            styles,
            marks,
            Id::new("access"),
            ACCESS[draft.access],
            lead,
            slot,
        ) {
            draft.access = (draft.access + 1) % ACCESS.len();
        }
    });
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

/// The editor of the open pill, under the message: where the source
/// comes from, its folder name, a repository's branch, Done and Remove.
/// It takes focus; Enter applies, Escape closes, both return to the text.
fn editor(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let Some(source) = draft
        .open_pill
        .and_then(|id| draft.pill(id))
        .map(|p| p.source.clone())
    else {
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
    let focus = std::mem::take(&mut draft.focus_editor) && ui.focus_requests_allowed();
    ui.container(Id::new("editor"), &panel, |ui| {
        ui.container(Id::new("row"), &row, |ui| {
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
            ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
            let w = Style::row().size(Sizing::Fixed(140.0), Sizing::FIT);
            if !source.kind.is_place() {
                ui.container(Id::new("name-box"), &w, |ui| {
                    if focus {
                        ui.focus(Id::new("name"));
                    }
                    let r = ui.text_field(Id::new("name"), &mut draft.name, "folder", &field);
                    done |= r.submitted;
                    close |= r.escaped;
                });
            }
            if source.kind == Kind::Git {
                ui.container(Id::new("branch-box"), &w, |ui| {
                    let r = ui.text_field(
                        Id::new("branch"),
                        &mut draft.branch,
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
        if let Some(why) = &draft.repo_nameerror {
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
        draft.remove_open();
    } else if done {
        draft.apply();
    } else if close {
        draft.close_editor();
    }
}

/// The chips in rows of at most six, as the toolkit's rows do not wrap.
fn chips(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let per = 6;
    let rows = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    let mut clicked = None;
    let mut removed = None;
    let mut add = false;
    let shown = draft.places();
    ui.container(Id::new("chips"), &rows, |ui| {
        let count = shown.len() + 1;
        for line in 0..count.div_ceil(per) {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S4)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("line").with(line as u64), &row, |ui| {
                for at in line * per..((line + 1) * per).min(count) {
                    if at == shown.len() {
                        add = icon_button(
                            ui,
                            marks,
                            Id::new("add"),
                            "Add context",
                            Icon::Plus,
                            IconButton {
                                size: (height::SMALL, height::SMALL),
                                icon: icon::SMALL,
                                ..IconButton::CONTROL
                            },
                        );
                        continue;
                    }
                    let (c, r) = chip(
                        ui,
                        styles,
                        marks,
                        Id::new("chip").with(at as u64),
                        &shown[at],
                        (false, false),
                    );
                    if c {
                        clicked = Some(at);
                    }
                    if r {
                        removed = Some(at);
                    }
                }
            });
        }
    });
    if let Some(at) = removed {
        // a place set in the text goes with its words; a base one leaves
        // the row
        let place = &shown[at];
        match draft
            .pills
            .iter()
            .find(|p| p.source == *place)
            .map(|p| p.id)
        {
            Some(id) => {
                draft.open_pill(id);
                draft.remove_open();
            }
            None => draft.chips.retain(|c| c != place || !c.removable()),
        }
    } else if let Some(at) = clicked {
        // a place changes the way it was set: by a token, its strip
        // saying what fits
        let prefix = match shown[at].kind {
            Kind::Machine => "machine:",
            Kind::Directory => "dir:",
            _ => "project:",
        };
        draft.retype(prefix);
    }
    if add {
        // the + starts a token where the caret is, as typing @ would
        draft.retype("");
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
fn strip(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let Some((token, reading)) = draft.reading() else {
        return;
    };
    let edge = match &reading {
        Reading::Wrong(_) => role::DANGER,
        Reading::Ready { .. } => role::BLUE,
        _ => role::LINE_STRONG,
    };
    let panel = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, space::S8))
        .gap(space::S4)
        .radius(radius::BLOCK)
        .fill(Paint::indexed(role::FILL_1))
        .border(1.0, tint(edge, 120));
    let mut picked = None;
    let mut hovered = None;
    ui.container(Id::new("strip"), &panel, |ui| {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        match &reading {
            Reading::Prefixes(fits) => {
                ui.container(Id::new("head"), &row, |ui| {
                    keycaps(
                        ui,
                        styles,
                        &[
                            ("\u{2191}\u{2193}", "choose"),
                            ("tab \u{21b5}", "insert"),
                            ("esc", "keep as text"),
                        ],
                    );
                });
                for (row_at, &at) in fits.iter().enumerate() {
                    let (prefix, kind, what, example) = PREFIXES[at];
                    let lit = row_at == draft.pick;
                    let id = Id::new("prefix").with(at as u64);
                    let node = ui.scoped(id);
                    let mut look = Style::row()
                        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                        .padding(Edges::xy(space::S8, 0.0))
                        .gap(space::S8)
                        .radius(radius::CONTROL)
                        .align(Align::Start, Align::Center);
                    if ui.hovered() == Some(node) && !lit {
                        hovered = Some(row_at);
                    }
                    if lit {
                        look = look.fill(Paint::indexed(role::FILL_2));
                    }
                    let mono = ink(&styles.mono, if lit { role::TEXT } else { role::TEXT_2 });
                    if ui
                        .clickable(id, Role::MenuItem, prefix, &look, |ui, _| {
                            icons::declare(
                                ui,
                                marks,
                                Id::new("i"),
                                kind.icon(),
                                icon::SMALL,
                                role::TEXT_2,
                            );
                            let w = Style::row().size(Sizing::Fixed(72.0), Sizing::FIT);
                            ui.container(Id::new("p"), &w, |ui| {
                                ui.label(Id::new("l"), prefix, &mono, false);
                            });
                            ui.label(Id::new("w"), what, &styles.ui, false);
                            ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
                            ui.label(
                                Id::new("e"),
                                example,
                                &ink(&styles.mono, role::TEXT_3),
                                false,
                            );
                        })
                        .clicked()
                    {
                        picked = Some(at);
                    }
                }
                if token.is_empty() {
                    let line = Style::row()
                        .size(Sizing::GROW, Sizing::FIT)
                        .padding(Edges::xy(space::S8, space::S2));
                    ui.container(Id::new("places"), &line, |ui| {
                        ui.label(
                            Id::new("l"),
                            "project:, dir: and machine: change where it runs",
                            &ink(&styles.caption, role::TEXT_3),
                            false,
                        );
                    });
                }
            }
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
                    keycaps(ui, styles, &[("esc", "keep as text")]);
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
                    keycaps(
                        ui,
                        styles,
                        &[("space tab \u{21b5}", "attach"), ("esc", "keep as text")],
                    );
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
                    keycaps(ui, styles, &[("esc", "keep as text")]);
                });
            }
        }
    });
    // the pointer lights the row it is over, as the arrows would
    if let Some(row) = hovered {
        draft.pick = row;
        ui.request_frame();
    }
    if let Some(at) = picked {
        draft.complete(at);
    }
}

#[allow(clippy::too_many_lines)] // one declaration, top to bottom
fn card(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let card = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(space::S12))
        .gap(space::S8)
        .radius(radius::FLOAT)
        .fill(Paint::indexed(role::BG_RAISED))
        .border(1.0, Paint::indexed(role::LINE_STRONG));
    ui.container(Id::new("card"), &card, |ui| {
        chips(ui, styles, marks, draft);
        let mut style = super::composer::field_style(ui);
        style.fill = None;
        style.border = None;
        style.focus_border = None;
        style.padding = Edges::xy(space::S4, space::S4);
        style.min_lines = 2;
        if ui.focus_requests_allowed() && std::mem::take(&mut draft.focus) {
            ui.focus(Id::new("message"));
        }
        if let Some((token, _)) = draft.reading()
            && token != draft.pick_for
        {
            draft.pick_for = token;
            draft.pick = 0;
        }
        // pills in a quiet link tint; tokens that do not read in the
        // danger tint, once the caret has left them
        let ranges: Vec<Range<usize>> = draft.pills.iter().map(|p| p.range.clone()).collect();
        let unresolved = draft.unresolved();
        let mut painted: Vec<(Range<usize>, Paint)> = ranges
            .iter()
            .map(|r| (r.clone(), tint(role::BLUE, 48)))
            .collect();
        painted.extend(
            unresolved
                .iter()
                .map(|r| (r.clone(), tint(role::DANGER, 48))),
        );
        draft.message.set_marks(&painted, radius::SMALL);
        let mut keys = StripKeys {
            pills: ranges,
            literal: &draft.literal,
            pick: &mut draft.pick,
            pick_for: &mut draft.pick_for,
            asked: Asked::default(),
        };
        let response = ui.text_field_with_hook(
            Id::new("message"),
            &mut draft.message,
            "Describe the task. Type @ to add a repository, pull request or ticket",
            &style,
            &mut keys,
        );
        let asked = keys.asked;
        if let Some(token) = asked.kept {
            draft.literal.push(token);
        }
        if response.changed || asked.attached {
            draft.fresh = None;
            draft.notice = None;
            // the chips are declared above: show a new one next frame
            if let Some(region) = draft.follow_edits()
                && draft.lift(region)
            {
                ui.request_frame();
            }
        }
        if let Some(range) = asked.open
            && let Some(id) = draft.pills.iter().find(|p| p.range == range).map(|p| p.id)
        {
            draft.open_pill(id);
        }
        // a click inside a pill selects it and opens its editor
        let (anchor, caret) = draft.message.selection();
        if anchor == caret
            && let Some(pill) = draft
                .pills
                .iter()
                .find(|p| p.range.start < caret && caret < p.range.end)
                .cloned()
        {
            draft.message.select(pill.range.start, pill.range.end);
            draft.open_pill(pill.id);
            ui.request_frame();
        }
        // Start and Enter check the draft as it is after this frame's edits,
        // every token wherever the caret is
        let blocked_at = draft.unresolved_all();
        let mut start = false;
        if response.submitted {
            // Enter with nothing to complete: Start, unless a token does not
            // read, which the caret then goes to
            match blocked_at.first() {
                Some(r) => {
                    draft.message.select(r.end, r.end);
                    draft.focus = true;
                }
                None => start = true,
            }
        }
        editor(ui, styles, marks, draft);
        strip(ui, styles, marks, draft);
        let footer = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let blocked = blocked_at.len();
        let empty = draft.message.text().trim().is_empty();
        ui.container(Id::new("footer"), &footer, |ui| {
            let (hint, slot) = match blocked {
                0 => ("@ adds a repository, pull request or ticket", role::TEXT_3),
                1 => ("Fix the red reference, or esc on it", role::DANGER),
                _ => ("Fix the red references, or esc on them", role::DANGER),
            };
            ui.label(Id::new("hint"), hint, &ink(&styles.label, slot), false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
            settings(ui, styles, marks, draft);
            let spec = Button::new(ButtonKind::Primary, "Start")
                .icon_after(Icon::ArrowUp)
                .enabled(!empty && blocked == 0);
            start |= button(ui, styles, Some(marks), Id::new("start"), spec);
        });
        if start && !empty && blocked == 0 {
            draft.notice = Some(draft.summary());
        }
        if let Some(notice) = &draft.notice {
            let line = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(space::S4, 0.0));
            ui.container(Id::new("notice"), &line, |ui| {
                ui.label(Id::new("t"), "Would start", &styles.ui_medium, false);
                ui.label(
                    Id::new("l"),
                    notice,
                    &ink(&styles.label, role::TEXT_2),
                    true,
                );
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(token: &str) -> Source {
        match read(token) {
            Reading::Ready { source, .. } => source,
            other => panic!("{token}: {other:?}"),
        }
    }

    #[test]
    fn git_tokens_say_their_transport_and_folder() {
        let https = read("git:https://github.com/cirocosta/ev");
        let Reading::Ready { facts, source, .. } = https else {
            panic!()
        };
        assert_eq!(facts[0], ("transport", "https".into()));
        assert_eq!(source.name, "ev");
        let ssh = ready("fonts=git:git@github.com:cirocosta/ev-fonts#v2");
        assert_eq!((ssh.name.as_str(), ssh.branch.as_str()), ("fonts", "v2"));
        assert!(matches!(read("git:https://"), Reading::Partial { .. }));
        assert!(matches!(read("git:ftp://x/y"), Reading::Wrong(_)));
        // OWNER/REPO alone is GitHub over https, with or without git:
        let short = ready("git:cirocosta/ev");
        assert_eq!(short.detail, "github.com/cirocosta/ev");
        assert_eq!(ready("cirocosta/ev#main").branch, "main");
        assert!(matches!(read("git:cirocosta/"), Reading::Partial { .. }));
    }

    #[test]
    fn pull_requests_read_by_shorthand_or_url() {
        let pr = ready("gh-pr:cirocosta/ev#123");
        assert_eq!((pr.kind, pr.name.as_str()), (Kind::Pull, "pr-123"));
        assert_eq!(
            ready("gh-pr:https://github.com/cirocosta/ev/pull/7").name,
            "pr-7"
        );
        assert!(matches!(
            read("gh-pr:cirocosta/ev#"),
            Reading::Partial { .. }
        ));
        assert!(matches!(read("gh-pr:cirocosta/ev#tip"), Reading::Wrong(_)));
    }

    #[test]
    fn a_bare_at_lists_the_source_kinds_and_narrows() {
        assert_eq!(read(""), Reading::Prefixes((0..SOURCE_KINDS).collect()));
        assert_eq!(read("gh"), Reading::Prefixes(vec![0, 1]));
        assert_eq!(read("p"), Reading::Prefixes(vec![4]));
        // a plain word is not an error: it may be an owner, or just text
        assert!(matches!(read("alice"), Reading::Partial { .. }));
        assert_eq!(ready("jira:ev-212").name, "EV-212");
        assert_eq!(ready("repo:cirocosta/ev#main").branch, "main");
    }

    #[test]
    fn urls_and_shorthands_say_what_they_are() {
        let pr = ready("https://github.com/cirocosta/ev/pull/7");
        assert_eq!((pr.kind, pr.label.as_str()), (Kind::Pull, "ev#7"));
        assert_eq!(ready("cirocosta/ev#123").kind, Kind::Pull);
        assert_eq!(ready("gh:https://github.com/cirocosta/ev").label, "ev");
        assert_eq!(
            ready("https://acme.atlassian.net/browse/EV-9").kind,
            Kind::Jira
        );
        assert_eq!(
            ready("https://gitlab.com/team/tool.git").detail,
            "gitlab.com/team/tool"
        );
    }

    #[test]
    fn a_finished_token_becomes_a_pill_in_place() {
        let draft = Draft::new("in @gh:cirocosta/ev issue 12");
        assert_eq!(draft.message.text(), "in ev issue 12");
        assert_eq!(draft.pills.len(), 1);
        assert_eq!(draft.pills[0].range, 3..5);
        assert_eq!(draft.pills[0].source.detail, "github.com/cirocosta/ev");
        // a pull request reads as repo#number; its folder stays pr-N
        let draft = Draft::new("fix @cirocosta/ev#4127 now");
        assert_eq!(draft.message.text(), "fix ev#4127 now");
        assert_eq!(draft.pills[0].source.name, "pr-4127");
        // an unfinished or unreadable one stays as typed
        let mut draft = Draft::new("Review @gh-pr:cirocosta/ev#tip and @gh:a/b");
        assert!(draft.pills.is_empty());
        assert_eq!(draft.unresolved(), vec![7..30]);
        // a place is a pill too, and sets where the session runs
        let draft = Draft::new("@project:agi fix it");
        assert_eq!(draft.message.text(), "agi fix it");
        let places = draft.places();
        assert_eq!(places[1].name, "agi");
        assert_eq!(places.len(), 2);
    }

    #[test]
    fn the_launch_target_follows_the_text_through_paste_undo_and_redo() {
        let machine = |d: &Draft| d.places()[0].name.clone();
        let mut draft = Draft::new("go ");
        assert_eq!(machine(&draft), "local");
        // two machines pasted at once: the last one written wins
        draft.message.insert("@machine:a @machine:b ");
        let region = draft.follow_edits().unwrap();
        assert!(draft.lift(region));
        assert_eq!(draft.message.text(), "go a b ");
        assert_eq!(machine(&draft), "b");
        // undo brings the tokens back as words: no pill, the old target
        draft.message.set_text("go @machine:a @machine:b ");
        draft.follow_edits();
        assert!(draft.pills.is_empty());
        assert_eq!(machine(&draft), "local");
        // redo puts the pills' words back; typing a space attaches again
        draft.message.set_text("go @machine:a @machine:b");
        draft.follow_edits();
        draft.message.insert(" ");
        let region = draft.follow_edits().unwrap();
        assert!(draft.lift(region));
        assert_eq!(machine(&draft), "b");
    }

    #[test]
    fn start_checks_every_token_wherever_the_caret_is() {
        let mut draft = Draft::new("Review @gh-pr:a/b#tip");
        // the caret is in the broken token: not drawn red, still refused
        assert!(draft.unresolved().is_empty());
        assert_eq!(draft.unresolved_all(), vec![7..21]);
    }

    #[test]
    fn only_a_space_just_typed_attaches() {
        let mut draft = Draft::new("see @gh:a/b");
        // a space typed after the token attaches it
        draft.message.insert(" ");
        let region = draft.follow_edits().unwrap();
        assert!(draft.lift(region));
        assert_eq!(draft.message.text(), "see b ");
        // the token coming back whole (as an undo brings it) stays text
        draft.message.set_text("see @gh:a/b ");
        let region = draft.follow_edits().unwrap();
        assert!(!draft.lift(region));
        assert!(draft.pills.is_empty());
        // escape keeps a token as text, a space after it too
        let mut draft = Draft::new("ping @types/node");
        draft.literal.push("types/node".into());
        draft.message.insert(" ");
        let region = draft.follow_edits().unwrap();
        assert!(!draft.lift(region));
        assert!(draft.unresolved().is_empty());
    }

    #[test]
    fn the_same_source_twice_shares_a_folder_and_names_do_not_collide() {
        let draft = Draft::new("@gh:a/tool and @gh:a/tool then @gh:b/tool ok");
        let names: Vec<&str> = draft.pills.iter().map(|p| p.source.name.as_str()).collect();
        assert_eq!(names, ["tool", "tool", "b-tool"]);
        // the project chip's name is taken too
        let draft = Draft::new("@gh:x/ev ok");
        assert_eq!(draft.pills[0].source.name, "x-ev");
    }

    #[test]
    fn pills_follow_edits_around_them_and_break_inside() {
        let mut draft = Draft::new("see @gh:a/core and @jira:EV-1 now");
        assert_eq!(draft.message.text(), "see core and EV-1 now");
        draft.message.set_text("please see core and EV-1 now");
        draft.follow_edits();
        assert_eq!(draft.pills[0].range, 11..15);
        assert_eq!(draft.pills[1].range, 20..24);
        draft.message.set_text("please see  and EV-1 now");
        draft.follow_edits();
        assert_eq!(draft.pills.len(), 1);
        assert_eq!(draft.pills[0].range, 16..20);
    }

    #[test]
    fn the_editor_renames_the_folder_and_refuses_bad_names() {
        let mut draft = Draft::new("in @gh:cirocosta/core and @jira:EV-2 ok");
        let (core, ticket) = (draft.pills[0].id, draft.pills[1].id);
        draft.open_pill(core);
        draft.name.set_text("bad name");
        assert!(!draft.apply());
        assert!(draft.repo_nameerror.is_some());
        draft.name.set_text("EV-2");
        assert!(!draft.apply(), "the ticket has that folder");
        draft.name.set_text("engine");
        assert!(draft.apply());
        // the label in the text stays; the folder changes
        assert_eq!(draft.message.text(), "in core and EV-2 ok");
        assert_eq!(draft.pill(core).unwrap().source.name, "engine");
        draft.open_pill(ticket);
        draft.remove_open();
        assert_eq!(draft.message.text(), "in core and ok");
    }

    #[test]
    fn the_caret_finds_its_token() {
        let text = "see @gh:a/b now";
        assert_eq!(token_at(text, 7), Some((4, 11)));
        assert_eq!(token_at(text, 2), None);
    }
}
