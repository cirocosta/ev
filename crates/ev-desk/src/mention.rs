//! The `@` mentions of the new-session page (`docs/desk.md`,
//! "Mentions in a new session"): what a query is, what the picker lists
//! for it, and which combinations a session refuses.
//!
//! A mention is context for the session the page creates, never text of
//! the first message: taking one removes its `@query` from the box and
//! shows it as a chip in the box, which Backspace removes as one unit.
//! Home can name a project, machine, in-place directory, or GitHub
//! repository to copy into a session volume.
//!
//! Everything here is pure: the page calls [`entries`] when the query or
//! the lists change, not every frame.

use std::ops::Range;

/// What the old page says when a second project is taken.
pub const ONE_PROJECT: &str =
    "Only one project can organize a session. Remove the existing project mention first.";
/// What it says when a second directory is taken.
pub const ONE_DIRECTORY: &str =
    "Only one directory can be used. Remove the existing directory mention first.";
/// What it says when the machine changes under a directory, which
/// belongs to the machine it was named on.
pub const PINNED: &str = "Context is pinned to its executing server. Remove the marked mentions before changing server; your prompt is retained.";
/// What this page says when a second machine is taken.
pub const ONE_MACHINE: &str =
    "Only one machine can run a session. Remove the existing machine mention first.";
/// The picker's line when nothing matches.
pub const NO_MATCH: &str = "No matches. Try OWNER/REPO, a ticket or a path.";
/// The picker's line while a machine's projects are being asked for.
pub const LOADING: &str = "Loading projects\u{2026}";

pub(crate) const REPO_OR_DIRECTORY: &str =
    "Use a repository copy or an existing directory, not both.";
const ONE_REPOSITORY: &str = "Remove the existing repository mention before adding another.";
const BAD_REPOSITORY: &str = "Enter @repo:OWNER/NAME or @repo:OWNER/NAME#BRANCH.";

/// What a mention names.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Machine,
    Project,
    Directory,
    Repository,
}

impl Kind {
    /// The prefix of its token, as typed after `@`.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Machine => "machine:",
            Kind::Project => "project:",
            Kind::Directory => "dir:",
            Kind::Repository => "repo:",
        }
    }
}

/// A taken mention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mention {
    /// The machine whose server runs the session, by name.
    Machine(String),
    /// The project that organizes the session.
    Project { id: String, name: String },
    /// A directory on the machine, used in place.
    Directory(String),
    /// A GitHub owner/name, optionally followed by #branch.
    Repository(String),
}

impl Mention {
    pub fn kind(&self) -> Kind {
        match self {
            Mention::Machine(_) => Kind::Machine,
            Mention::Project { .. } => Kind::Project,
            Mention::Directory(_) => Kind::Directory,
            Mention::Repository(_) => Kind::Repository,
        }
    }

    /// What its chip reads.
    pub fn label(&self) -> &str {
        match self {
            Mention::Machine(name)
            | Mention::Directory(name)
            | Mention::Repository(name)
            | Mention::Project { name, .. } => name,
        }
    }
}

/// What taking an entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The mention becomes a chip.
    Take(Mention),
    /// "Existing directory": the query becomes `@dir:`, and the
    /// path is typed in the box.
    TypeDirectory,
    /// A line that names what to type; taking it says why it cannot.
    Hint,
    /// A source kind (`gh:`, `gh-pr:`, `jira:`, `git:`): the query becomes
    /// `@` and the kind, and the token stays open for the rest.
    Kind(&'static str),
    /// A source used before: the query becomes it, a pill at once.
    Source(String),
}

/// A source used before, as the picker offers it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    /// What the row says: `owner/repo`, `repo#123`, the ticket's key.
    pub label: String,
    /// The token it puts back, without the `@`.
    pub token: String,
    /// What kind of source it is, in words.
    pub detail: &'static str,
}

/// The source kinds the picker offers, with the words a query may start
/// with to find each.
/// The prefixes are [`crate::chrome::refs::source_prefixes`], in order;
/// the picker adds its own words and the words a query may start with.
const SOURCE_KINDS: [(&str, &str, &[&str]); 4] = [
    (
        "gh:",
        "GitHub repository",
        &["gh", "github", "repo", "repository", "git"],
    ),
    (
        "gh-pr:",
        "Pull request",
        &["gh-pr", "pr", "pull", "request", "github"],
    ),
    ("jira:", "Jira ticket", &["jira", "ticket", "issue"]),
    ("git:", "Git URL", &["git", "url", "ssh", "https"]),
];

/// A row of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    /// What the row is, or why it cannot be taken.
    pub detail: &'static str,
    pub pick: Pick,
    /// The sentence a refused take shows; `None` for a row that can be
    /// taken.
    pub refused: Option<&'static str>,
}

/// The `@` query before the caret: the range from the `@` to the caret
/// and the text after the `@`. An `@` counts at the start or after
/// whitespace, and the query holds no whitespace. A selection is no
/// caret.
pub fn query(text: &str, (anchor, head): (usize, usize)) -> Option<(Range<usize>, &str)> {
    if anchor != head || head > text.len() || !text.is_char_boundary(head) {
        return None;
    }
    let before = &text[..head];
    let token = before.rsplit(char::is_whitespace).next()?;
    let typed = token.strip_prefix('@')?;
    Some((head - token.len()..head, typed))
}

/// What the picker draws from.
pub struct Catalog<'a> {
    /// The machines as `(name, label)`.
    pub machines: &'a [(String, String)],
    /// The projects as `(id, name)`.
    pub projects: &'a [(String, String)],
    /// The mentions taken.
    pub taken: &'a [Mention],
    /// The kind a context chip opened the picker to change: a mention of
    /// it is replaced, not refused.
    pub replacing: Option<Kind>,
    /// Sources used before, best first for the project chosen.
    pub recents: &'a [Recent],
}

impl Catalog<'_> {
    /// Whether a mention of `kind` is taken and not being replaced.
    fn holds(&self, kind: Kind) -> bool {
        self.replacing != Some(kind) && self.taken.iter().any(|m| m.kind() == kind)
    }

    /// Why a mention of `kind` cannot be taken: a short reason for the
    /// row and the sentence for a take.
    pub(crate) fn refusal(&self, kind: Kind) -> Option<(&'static str, &'static str)> {
        match kind {
            Kind::Project if self.holds(Kind::Project) => {
                Some(("A project is already selected", ONE_PROJECT))
            }
            Kind::Repository if self.holds(Kind::Repository) => {
                Some(("A repository is already selected", ONE_REPOSITORY))
            }
            Kind::Repository if self.holds(Kind::Directory) => {
                Some(("Remove the existing directory first", REPO_OR_DIRECTORY))
            }
            Kind::Directory if self.holds(Kind::Repository) => {
                Some(("Remove the repository first", REPO_OR_DIRECTORY))
            }
            Kind::Directory if self.holds(Kind::Directory) => {
                Some(("A directory is already selected", ONE_DIRECTORY))
            }
            Kind::Machine if self.holds(Kind::Directory) => {
                Some(("Remove the directory to change machine", PINNED))
            }
            Kind::Machine if self.holds(Kind::Machine) => {
                Some(("A machine is already chosen", ONE_MACHINE))
            }
            _ => None,
        }
    }

    fn entry(&self, label: &str, detail: &'static str, mention: Mention) -> Entry {
        let refusal = self.refusal(mention.kind());
        Entry {
            label: label.to_owned(),
            detail: refusal.map_or(detail, |(why, _)| why),
            refused: refusal.map(|(_, sentence)| sentence),
            pick: Pick::Take(mention),
        }
    }
}

/// Whether the rows for `typed` include sources used before: not for a
/// kind's query or a path, nor when a chip changes a place.
pub fn lists_recents(typed: &str, replacing: bool) -> bool {
    !replacing && !typed.contains(':') && !typed.contains('/')
}

/// The most rows of mentions the picker lists before its actions.
pub const MAX_ROWS: usize = 12;

/// The rows for `typed` (the query after `@`): the projects and machines
/// whose token holds it, best matches first, then a typed directory, then
/// the actions. Matching ignores case.
#[allow(clippy::too_many_lines)] // one ordered list of every kind of row
pub fn entries(typed: &str, catalog: &Catalog) -> Vec<Entry> {
    if typed == "repo" || typed.starts_with(Kind::Repository.prefix()) {
        let spec = typed
            .strip_prefix(Kind::Repository.prefix())
            .unwrap_or_default();
        return vec![if repository_input(spec).is_some() {
            let detail = if spec.contains('#') {
                "Copies the selected branch"
            } else {
                "Copies the default branch"
            };
            catalog.entry(spec, detail, Mention::Repository(spec.to_owned()))
        } else {
            Entry {
                label: "Type a GitHub repository".to_owned(),
                detail: "OWNER/NAME or OWNER/NAME#BRANCH after @repo:",
                pick: Pick::Hint,
                refused: Some(BAD_REPOSITORY),
            }
        }];
    }
    let query = typed.to_lowercase();
    // keep catalogue order within each rank without building discarded rows
    let mut ranked: [Vec<Entry>; 3] = Default::default();
    let rank = |kind: Kind, name: &str| -> Option<usize> {
        let name = name.to_lowercase();
        // the kind's own word counts only once a `:` is typed: `@c` must
        // not match every machine because "machine:" holds a c
        let bare = query.strip_prefix(kind.prefix()).unwrap_or(&query);
        let matched = if query.contains(':') {
            format!("{}{name}", kind.prefix()).starts_with(&query) || name.contains(bare)
        } else {
            name.contains(bare)
        };
        if !matched {
            return None;
        }
        Some(if name == bare {
            0
        } else if name.starts_with(bare) {
            1
        } else {
            2
        })
    };
    for (id, name) in catalog.projects.iter().filter(|(id, _)| !id.is_empty()) {
        if let Some(r) = rank(Kind::Project, name)
            && ranked[r].len() < MAX_ROWS
        {
            let mention = Mention::Project {
                id: id.clone(),
                name: name.clone(),
            };
            ranked[r].push(catalog.entry(name, "Project", mention));
        }
    }
    // one machine is no choice
    if catalog.machines.len() > 1 {
        for (name, _) in catalog.machines {
            if let Some(r) = rank(Kind::Machine, name)
                && ranked[r].len() < MAX_ROWS
            {
                let mention = Mention::Machine(name.clone());
                ranked[r].push(catalog.entry(name, "Machine", mention));
            }
        }
    }
    let mut rows: Vec<Entry> = ranked.into_iter().flatten().take(MAX_ROWS).collect();
    let refusal = catalog.refusal(Kind::Directory);
    if let Some(path) = directory_path(typed) {
        if crate::start::check_path(path).is_ok() {
            let mention = Mention::Directory(path.to_owned());
            rows.insert(
                0,
                catalog.entry(path, "Uses your existing files directly", mention),
            );
        } else {
            rows.insert(
                0,
                Entry {
                    label: "Type a directory".to_owned(),
                    detail: "An absolute path, or one under ~",
                    pick: Pick::Hint,
                    refused: Some(refusal.map_or(crate::start::BAD_PATH, |(_, s)| s)),
                },
            );
        }
    } else if offers_directory(&query) {
        rows.push(Entry {
            label: "Existing directory".to_owned(),
            detail: refusal.map_or(Kind::Directory.prefix(), |(why, _)| why),
            pick: Pick::TypeDirectory,
            refused: refusal.map(|(_, s)| s),
        });
    }
    // a chip opened the picker to change a place: only places
    if !lists_recents(&query, catalog.replacing.is_some()) {
        return rows;
    }
    // sources used before come first, then the places, then the kinds of
    // source: one list, so `@` never ends in nothing
    let recents: Vec<Entry> = catalog
        .recents
        .iter()
        .filter(|r| query.is_empty() || r.label.to_lowercase().contains(&query))
        .take(if query.is_empty() { 5 } else { 3 })
        .map(|r| Entry {
            label: r.label.clone(),
            detail: r.detail,
            pick: Pick::Source(r.token.clone()),
            refused: None,
        })
        .collect();
    let kinds = SOURCE_KINDS
        .iter()
        .filter(|(_, _, words)| query.is_empty() || words.iter().any(|w| w.starts_with(&query)))
        .map(|(prefix, what, _)| Entry {
            label: (*what).to_owned(),
            detail: prefix,
            pick: Pick::Kind(prefix),
            refused: None,
        });
    // a kind the letters begin comes before a place: the places have
    // their chips, and `@` is mostly for sources
    let mut all = recents;
    all.extend(kinds);
    all.extend(rows);
    // nothing fits: the picker says so under its rows, and Enter takes
    // nothing
    all
}

/// Convert a GitHub mention to the named checkout the server prepares.
pub(crate) fn repository_input(spec: &str) -> Option<ev_protocol::VolumeInput> {
    let (repository, branch) = match spec.split_once('#') {
        Some((repository, branch)) if !branch.is_empty() && !branch.contains('#') => {
            (repository, branch)
        }
        Some(_) => return None,
        None => (spec, ""),
    };
    let (owner, name) = repository.split_once('/')?;
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || name.is_empty()
        || name.len() > 100
        || matches!(name, "." | "..")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        return None;
    }
    Some(ev_protocol::VolumeInput {
        name: if ev_protocol::valid_input_name(name, false) {
            name
        } else {
            "repository"
        }
        .to_owned(),
        repository: format!("https://github.com/{repository}.git"),
        branch: branch.to_owned(),
        ..ev_protocol::VolumeInput::default()
    })
}

/// The path a query names: after `dir:`, or on its own, since a path says
/// what it is.
pub(crate) fn directory_path(typed: &str) -> Option<&str> {
    typed.strip_prefix(Kind::Directory.prefix()).or_else(|| {
        (typed == "~" || typed.starts_with('/') || typed.starts_with("~/")).then_some(typed)
    })
}

/// Whether "Existing directory" answers `query`: an empty one, or
/// the start of one of its words.
fn offers_directory(query: &str) -> bool {
    let q = query.trim_end_matches(':');
    q.is_empty()
        || ["dir", "directory", "existing", "folder"]
            .iter()
            .any(|w| w.starts_with(q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_exact_match_outranks_a_full_prefix_bucket() {
        let projects: Vec<_> = (0..24)
            .map(|i| (i.to_string(), format!("alpha {i:02}")))
            .collect();
        let machines = [
            ("alpha".into(), "Alpha".into()),
            ("away".into(), "Away".into()),
        ];
        let catalog = Catalog {
            machines: &machines,
            projects: &projects,
            taken: &[],
            replacing: None,
            recents: &[],
        };
        let rows = entries("alpha", &catalog);
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].pick, Pick::Take(Mention::Machine("alpha".into())));
        for (row, (_, name)) in rows[1..].iter().zip(&projects) {
            assert_eq!(&row.label, name);
        }
    }

    #[test]
    fn the_pickers_source_kinds_are_the_references_prefixes() {
        let picker: Vec<&str> = SOURCE_KINDS.iter().map(|&(prefix, ..)| prefix).collect();
        let refs: Vec<&str> = crate::chrome::refs::source_prefixes().collect();
        assert_eq!(picker, refs);
    }

    fn projects() -> Vec<(String, String)> {
        vec![
            (String::new(), "Unassigned".into()),
            ("p1".into(), "Research".into()),
            ("p2".into(), "Website".into()),
            ("p3".into(), "Re".into()),
        ]
    }

    fn machines() -> Vec<(String, String)> {
        vec![
            ("alpha".into(), "alpha".into()),
            ("beta".into(), "beta".into()),
        ]
    }

    fn labels(rows: &[Entry]) -> Vec<&str> {
        rows.iter().map(|e| e.label.as_str()).collect()
    }

    #[test]
    fn a_query_starts_at_an_at_sign_after_space_and_ends_at_the_caret() {
        let text = "fix @proj then";
        assert_eq!(query(text, (9, 9)), Some((4..9, "proj")));
        assert_eq!(query(text, (5, 5)), Some((4..5, "")));
        // past a space the query is over
        assert_eq!(query(text, (14, 14)), None);
        // an address is not a mention
        assert_eq!(query("mail a@b", (8, 8)), None);
        // a selection is not a caret
        assert_eq!(query(text, (4, 9)), None);
        assert_eq!(query("@", (1, 1)), Some((0..1, "")));
    }

    #[test]
    fn an_empty_query_lists_projects_machines_and_the_directory_action() {
        let (p, m) = (projects(), machines());
        let catalog = Catalog {
            machines: &m,
            projects: &p,
            taken: &[],
            replacing: None,
            recents: &[],
        };
        let rows = entries("", &catalog);
        assert_eq!(
            labels(&rows),
            [
                "GitHub repository",
                "Pull request",
                "Jira ticket",
                "Git URL",
                "Research",
                "Website",
                "Re",
                "alpha",
                "beta",
                "Existing directory"
            ]
        );
        // one machine is not offered
        let one = vec![("alpha".to_owned(), "alpha".to_owned())];
        let single = Catalog {
            machines: &one,
            ..catalog
        };
        assert!(!labels(&entries("", &single)).contains(&"alpha"));
    }

    #[test]
    fn typing_filters_with_exact_and_prefix_matches_first() {
        let (p, m) = (projects(), machines());
        let catalog = Catalog {
            machines: &m,
            projects: &p,
            taken: &[],
            replacing: None,
            recents: &[],
        };
        // "re" begins "repository", a word of the GitHub kinds
        assert_eq!(
            labels(&entries("re", &catalog)),
            ["GitHub repository", "Pull request", "Re", "Research"]
        );
        assert_eq!(labels(&entries("project:web", &catalog)), ["Website"]);
        assert_eq!(labels(&entries("BET", &catalog)), ["beta"]);
        assert_eq!(labels(&entries("dir", &catalog)), ["Existing directory"]);
        assert_eq!(labels(&entries("zzz", &catalog)), [] as [&str; 0]);
    }

    #[test]
    fn a_typed_directory_is_offered_once_its_path_can_be_sent() {
        let (p, m) = (projects(), machines());
        let catalog = Catalog {
            machines: &m,
            projects: &p,
            taken: &[],
            replacing: None,
            recents: &[],
        };
        let rows = entries("dir:~/src/app", &catalog);
        assert_eq!(
            rows[0].pick,
            Pick::Take(Mention::Directory("~/src/app".into()))
        );
        // a path needs no kind before it
        for path in ["~/src/app", "/srv/app"] {
            let rows = entries(path, &catalog);
            assert_eq!(labels(&rows), [path]);
            assert_eq!(rows[0].pick, Pick::Take(Mention::Directory(path.into())));
        }
        let rows = entries("dir:src", &catalog);
        assert_eq!(rows[0].pick, Pick::Hint);
        assert_eq!(rows[0].refused, Some(crate::start::BAD_PATH));
    }

    #[test]
    fn a_second_project_or_directory_is_refused_in_the_old_words() {
        let (p, m) = (projects(), machines());
        let taken = vec![
            Mention::Project {
                id: "p1".into(),
                name: "Research".into(),
            },
            Mention::Directory("/srv/app".into()),
        ];
        let catalog = Catalog {
            machines: &m,
            projects: &p,
            taken: &taken,
            replacing: None,
            recents: &[],
        };
        let rows = entries("", &catalog);
        let project = rows
            .iter()
            .find(|e| e.label == "Research")
            .expect("Research");
        assert_eq!(project.refused, Some(ONE_PROJECT));
        let machine = rows.iter().find(|e| e.label == "alpha").expect("alpha");
        assert_eq!(machine.refused, Some(PINNED));
        let action = rows.last().expect("the action");
        assert_eq!(action.refused, Some(ONE_DIRECTORY));
        assert_eq!(
            entries("dir:/tmp", &catalog)[0].refused,
            Some(ONE_DIRECTORY)
        );
        // a context chip that changes the project replaces it
        let replacing = Catalog {
            replacing: Some(Kind::Project),
            recents: &[],
            ..catalog
        };
        assert_eq!(entries("", &replacing)[0].refused, None);
    }
}
