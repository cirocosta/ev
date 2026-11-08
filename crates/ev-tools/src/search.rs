use crate::{Result, Returns, ToolError, ToolResult, cut, resolve};
use ev_protocol::{Facts, SearchFacts};
use globset::{GlobBuilder, GlobMatcher};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A content search skips a larger file.
const MAX_SEARCHED: u64 = 4 << 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    limit: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrepArgs {
    query: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    include: String,
    #[serde(default)]
    limit: usize,
}

impl GlobArgs {
    pub(crate) fn validate_recipe(&self) -> Result<()> {
        recipe_limit(self.limit)?;
        glob_matcher(&self.pattern).map(|_| ())
    }
}
impl GrepArgs {
    pub(crate) fn validate_recipe(&self) -> Result<()> {
        recipe_limit(self.limit)?;
        Regex::new(&self.query)
            .map_err(|e| ToolError(format!("invalid regular expression: {e}")))?;
        if !self.include.is_empty() {
            glob_matcher(&self.include)?;
        }
        Ok(())
    }
}
fn recipe_limit(limit: usize) -> Result<()> {
    if limit > 1000 {
        return Err(ToolError(
            "deferred search limit must be at most 1000".into(),
        ));
    }
    Ok(())
}

/// Sequential prepared searches bound retained matches before cloning a line.
/// Eager search collection and its existing batching policy are unchanged.
pub(crate) fn prepared_glob(
    directory: &Path,
    a: &GlobArgs,
    cancelled: &AtomicBool,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let matcher = glob_matcher(&a.pattern)?;
    let mut hits = PreparedMatches::new(a.limit);
    walk(
        &search_root(directory, &a.path)?,
        cancelled,
        &mut |relative, _| {
            if matcher.matches(relative) {
                hits.push(relative, None, true)
            } else {
                Ok(true)
            }
        },
    )?;
    Ok(hits.finish())
}

pub(crate) fn prepared_grep(
    directory: &Path,
    a: &GrepArgs,
    cancelled: &AtomicBool,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let query =
        Regex::new(&a.query).map_err(|e| ToolError(format!("invalid regular expression: {e}")))?;
    let prefilter = whole_file(&a.query);
    let include = if a.include.is_empty() {
        None
    } else {
        Some(glob_matcher(&a.include)?)
    };
    let mut hits = PreparedMatches::new(a.limit);
    let skipped = Skipped::default();
    walk(
        &search_root(directory, &a.path)?,
        cancelled,
        &mut |relative, path| {
            let named = if relative == "." {
                path.file_name()
                    .map_or(relative.into(), |name| name.to_string_lossy())
            } else {
                relative.into()
            };
            if include
                .as_ref()
                .is_some_and(|matcher| !matcher.matches(&named))
            {
                return Ok(true);
            }
            // one bounded file at a time; no batch of owned matching lines.
            let Some(text) = skipped.read(path) else {
                return Ok(true);
            };
            if prefilter
                .as_ref()
                .is_some_and(|matcher| !text.contains('\r') && !matcher.is_match(&text))
            {
                return Ok(true);
            }
            let mut first = true;
            for (index, line) in text.lines().enumerate() {
                if cancelled.load(Ordering::Acquire) {
                    return Err(ToolError("search interrupted".into()));
                }
                if query.is_match(line) {
                    if !hits.push(relative, Some((index + 1, line)), first)? {
                        return Ok(false);
                    }
                    first = false;
                }
            }
            Ok(true)
        },
    )?;
    Ok(skipped.report(hits.finish()))
}

/// The files a content search could not search, across its workers.
#[derive(Default)]
struct Skipped(AtomicU64);
impl Skipped {
    /// The text to search in a file; one without any is counted.
    fn read(&self, path: &Path) -> Option<String> {
        let text = crate::files::read_text_limit(path, MAX_SEARCHED).ok();
        if text.is_none() {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        text
    }

    fn report(
        &self,
        (mut result, mut data): (ToolResult, Option<serde_json::Value>),
    ) -> (ToolResult, Option<serde_json::Value>) {
        let skipped = self.0.load(Ordering::Relaxed);
        if skipped > 0 {
            let _ = write!(
                result.text,
                "\n[skipped {skipped} files: over 4 MiB, binary, not UTF-8 or unreadable]"
            );
            if let Some(data) = &mut data {
                data["skipped"] = skipped.into();
            }
        }
        (result, data)
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum BorrowedHit<'a> {
    Path(&'a str),
    Line {
        path: &'a str,
        line: usize,
        text: &'a str,
    },
}

struct PreparedMatches {
    lines: Vec<Hit>,
    facts: SearchFacts,
    encoded_bytes: usize,
    limit: usize,
}

impl PreparedMatches {
    fn new(limit: usize) -> Self {
        Self {
            lines: Vec::new(),
            facts: SearchFacts::default(),
            // true is shorter than false, so this also covers limited results.
            encoded_bytes: b"{\"matches\":[],\"limited\":false,\"skipped\":4294967295}".len(),
            limit: if limit == 0 { 200 } else { limit },
        }
    }

    fn push(&mut self, path: &str, line: Option<(usize, &str)>, first: bool) -> Result<bool> {
        if self.lines.len() == self.limit {
            self.facts.limited = true;
            return Ok(false);
        }
        let borrowed = match line {
            Some((line, text)) => BorrowedHit::Line { path, line, text },
            None => BorrowedHit::Path(path),
        };
        let separator = usize::from(!self.lines.is_empty());
        let room = crate::codemode::MAX_DATA.saturating_sub(self.encoded_bytes + separator);
        let bytes = crate::prepared_read::encoded_size(&borrowed, room)?;
        self.encoded_bytes += separator + bytes;
        // the complete encoded representation fits before any matching text
        // or path is cloned into the retained result collection.
        self.lines.push(Hit {
            path: path.into(),
            line: line.map(|(number, text)| (number, text.into())),
        });
        if first {
            self.facts.files += 1;
        }
        Ok(true)
    }

    fn finish(mut self) -> (ToolResult, Option<serde_json::Value>) {
        self.facts.matches = self.lines.len() as u64;
        let mut text = if self.lines.is_empty() {
            "no matches".into()
        } else {
            self.lines
                .iter()
                .map(Hit::text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        if self.facts.limited {
            text.push_str("\n[limit reached; narrow the search]");
        }
        let matches: Vec<serde_json::Value> = self
            .lines
            .into_iter()
            .map(|hit| match hit.line {
                None => serde_json::Value::String(hit.path),
                Some((line, text)) => serde_json::json!({"path":hit.path,"line":line,"text":text}),
            })
            .collect();
        let data = serde_json::json!({"matches":matches,"limited":self.facts.limited});
        (
            ToolResult {
                text,
                facts: Some(Facts {
                    search: Some(self.facts),
                    ..Facts::default()
                }),
                ..ToolResult::default()
            },
            Some(data),
        )
    }
}

/// One match: a path relative to the search root, and for content
/// searches the one-based line and its text.
struct Hit {
    path: String,
    line: Option<(usize, String)>,
}
impl Hit {
    fn text(&self) -> String {
        match &self.line {
            None => self.path.clone(),
            Some((number, text)) => format!(
                "{}:{number}: {}{}",
                self.path,
                cut(text, 300),
                if text.len() > 300 { "..." } else { "" }
            ),
        }
    }
}

/// Returns code-mode data when structured: `{matches, limited}`, with
/// paths relative to the search `path` as in the text.
pub(crate) fn glob(
    directory: &Path,
    a: &GlobArgs,
    cancelled: &AtomicBool,
    returns: Returns,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let matcher = glob_matcher(&a.pattern)?;
    collect(
        &search_root(directory, &a.path)?,
        a.limit,
        cancelled,
        returns,
        1,
        |relative, _, _| {
            Ok(if matcher.matches(relative) {
                vec![Hit {
                    path: relative.into(),
                    line: None,
                }]
            } else {
                vec![]
            })
        },
    )
}
pub(crate) fn grep(
    directory: &Path,
    a: &GrepArgs,
    cancelled: &AtomicBool,
    returns: Returns,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let query =
        Regex::new(&a.query).map_err(|e| ToolError(format!("invalid regular expression: {e}")))?;
    let prefilter = whole_file(&a.query);
    let include = if a.include.is_empty() {
        None
    } else {
        Some(glob_matcher(&a.include)?)
    };
    let skipped = Skipped::default();
    collect(
        &search_root(directory, &a.path)?,
        a.limit,
        cancelled,
        returns,
        GREP_BATCH,
        |relative, path, cap| {
            // a single file searched names itself "."; filter by its name.
            let named = if relative == "." {
                path.file_name()
                    .map_or(relative.into(), |name| name.to_string_lossy())
            } else {
                relative.into()
            };
            if include.as_ref().is_some_and(|m| !m.matches(&named)) {
                return Ok(vec![]);
            }
            let Some(text) = skipped.read(path) else {
                return Ok(vec![]);
            };
            // one pass over the file rules out most of them; files it
            // admits are checked line by line as before.
            if let Some(prefilter) = &prefilter
                && !text.contains('\r')
                && !prefilter.is_match(&text)
            {
                return Ok(vec![]);
            }
            let mut found = Vec::new();
            for (index, line) in text.lines().enumerate() {
                // past the cap the search is limited and these lines unused.
                if found.len() == cap {
                    break;
                }
                if cancelled.load(Ordering::Acquire) {
                    return Err(ToolError("search interrupted".into()));
                }
                if query.is_match(line) {
                    found.push(Hit {
                        path: relative.into(),
                        line: Some((index + 1, line.into())),
                    });
                }
            }
            Ok(found)
        },
    )
    .map(|found| skipped.report(found))
}
/// A regex that matches a file whenever `query` matches one of its lines,
/// when the file has no carriage returns: `^` and `$` match at line
/// boundaries, and other syntax means the same in a line as in the file.
/// Patterns that anchor to the whole text, as `\A` and `\z` do, have none.
fn whole_file(query: &str) -> Option<Regex> {
    use regex_syntax::hir::Look;
    let hir = regex_syntax::ParserBuilder::new()
        .multi_line(true)
        .build()
        .parse(query)
        .ok()?;
    let looks = hir.properties().look_set();
    if looks.contains(Look::Start) || looks.contains(Look::End) {
        return None;
    }
    RegexBuilder::new(query).multi_line(true).build().ok()
}
struct Matcher {
    glob: GlobMatcher,
    literal: GlobMatcher,
    basename: bool,
}
impl Matcher {
    fn matches(&self, path: &str) -> bool {
        let path = if self.basename {
            path.rsplit('/').next().unwrap_or(path)
        } else {
            path
        };
        self.glob.is_match(path) || self.literal.is_match(path)
    }
}
fn glob_matcher(pattern: &str) -> Result<Matcher> {
    if pattern.starts_with('/') {
        return Err(ToolError(
            "a pattern is relative to path; give the directory as path".into(),
        ));
    }
    let relative = pattern.strip_prefix("./").unwrap_or(pattern);
    if relative.is_empty() {
        return Err(ToolError("empty pattern".into()));
    }
    let build = |glob: &str, backslash_escape| {
        GlobBuilder::new(glob)
            .literal_separator(true)
            .backslash_escape(backslash_escape)
            .build()
            .map(|glob| glob.compile_matcher())
            .map_err(|e| ToolError(e.to_string()))
    };
    // a path such as app/[id]/*.tsx also finds itself: these characters are
    // read as themselves, and only * and ? stay live.
    let literal: String = relative
        .chars()
        .map(|c| match c {
            '[' | ']' | '{' | '}' => format!("[{c}]"),
            c => c.to_string(),
        })
        .collect();
    Ok(Matcher {
        glob: build(relative, true)?,
        literal: build(&literal, false)?,
        // ./*.rs names the top level, not every file name.
        basename: !pattern.contains('/'),
    })
}
/// Files a content search reads and matches together, in parallel.
const GREP_BATCH: usize = 128;

/// Match files in walk order, `batch` at a time on several threads; results
/// keep walk order, so the limit cuts the same matches at any batch size.
/// `matching` may stop at the cap it receives, one past the limit.
fn collect(
    root: &Path,
    limit: usize,
    cancelled: &AtomicBool,
    returns: Returns,
    batch: usize,
    matching: impl Fn(&str, &Path, usize) -> Result<Vec<Hit>> + Sync,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let limit = if limit == 0 { 200 } else { limit };
    let mut lines: Vec<Hit> = Vec::new();
    let mut facts = SearchFacts::default();
    // the count reads cgroup limits, so ask once per search.
    let workers = if batch > 1 {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(4)
    } else {
        1
    };
    let mut pending: Vec<(String, PathBuf)> = Vec::with_capacity(batch);
    let mut take = |pending: &mut Vec<(String, PathBuf)>| -> Result<bool> {
        for found in match_all(pending, workers, limit.saturating_add(1), &matching)? {
            if !found.is_empty() && lines.len() < limit {
                facts.files += 1;
            }
            lines.extend(found);
            // an exact fit is complete unless another match exists.
            if lines.len() > limit {
                facts.limited = true;
                return Ok(false);
            }
        }
        pending.clear();
        Ok(true)
    };
    let mut going = true;
    walk(root, cancelled, &mut |relative, path| {
        pending.push((relative.into(), path.into()));
        if pending.len() >= batch {
            going = take(&mut pending)?;
        }
        Ok(going)
    })?;
    if going {
        take(&mut pending)?;
    }
    lines.truncate(limit);
    facts.matches = lines.len() as u64;
    let mut text = if lines.is_empty() {
        "no matches".into()
    } else {
        lines.iter().map(Hit::text).collect::<Vec<_>>().join("\n")
    };
    if facts.limited {
        text.push_str("\n[limit reached; narrow the search]");
    }
    // paths stay relative to the search path, exactly as the text shows them.
    let data = (returns == Returns::Data).then(|| {
        let matches: Vec<serde_json::Value> = lines
            .iter()
            .map(|hit| match &hit.line {
                None => serde_json::Value::String(hit.path.clone()),
                Some((number, text)) => {
                    serde_json::json!({"path": hit.path, "line": number, "text": text})
                }
            })
            .collect();
        serde_json::json!({"matches": matches, "limited": facts.limited})
    });
    Ok((
        ToolResult {
            text,
            facts: Some(Facts {
                search: Some(facts),
                ..Facts::default()
            }),
            ..ToolResult::default()
        },
        data,
    ))
}
fn match_all(
    files: &[(String, PathBuf)],
    workers: usize,
    cap: usize,
    matching: &(impl Fn(&str, &Path, usize) -> Result<Vec<Hit>> + Sync),
) -> Result<Vec<Vec<Hit>>> {
    if files.len() < 2 || workers == 1 {
        return files
            .iter()
            .map(|(relative, path)| matching(relative, path, cap))
            .collect();
    }
    std::thread::scope(|scope| {
        let searching: Vec<_> = files
            .chunks(files.len().div_ceil(workers))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(relative, path)| matching(relative, path, cap))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        searching
            .into_iter()
            .flat_map(|chunk| chunk.join().expect("search worker"))
            .collect()
    })
}
/// A missing or unreadable root is an error rather than no matches, naming the
/// path as given so that a long working directory leaves room for the reason.
/// An explicit root that is a link is followed; links below it are not.
fn search_root(directory: &Path, given: &str) -> Result<PathBuf> {
    let root = resolve(directory, given);
    let given = if given.is_empty() { "." } else { given };
    let named = |error: std::io::Error| ToolError(format!("{given}: {error}"));
    let mut kind = fs::symlink_metadata(&root).map_err(named)?.file_type();
    let root = if kind.is_symlink() {
        let target = fs::canonicalize(&root).map_err(named)?;
        kind = fs::metadata(&target).map_err(named)?.file_type();
        target
    } else {
        root
    };
    // the walk skips an unreadable directory, which for the root would
    // answer as an empty tree.
    if kind.is_dir() {
        fs::read_dir(&root).map_err(named)?;
    }
    Ok(root)
}
/// Whether the repository's ignore rules above `root` leave it out: it is
/// ignored itself, as by `out/`, or its contents are, by a rule that names
/// a directory, as `logs/*` does. A root named explicitly is then searched
/// without the rules above it, which drops their other patterns there too.
/// A rule naming no directory, as an allowlist's `*` or `**/*`, filters
/// every directory alike and stays. As in git, each directory's rules are
/// anchored at it and the nearest one that decides wins.
fn ignored_by_parents(root: &Path) -> bool {
    let Some(repository) = root
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists())
    else {
        return false;
    };
    let probe = root.join("ev-probe");
    for dir in root.ancestors().skip(1) {
        let mut rules = ignore::gitignore::GitignoreBuilder::new(dir);
        // later files win: exclude, then .gitignore, then .ignore.
        if dir == repository {
            rules.add(dir.join(".git/info/exclude"));
        }
        rules.add(dir.join(".gitignore"));
        rules.add(dir.join(".ignore"));
        if let Ok(rules) = rules.build() {
            match rules.matched_path_or_any_parents(root, true) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
            match rules.matched(&probe, false) {
                ignore::Match::Ignore(rule) => return names_directory(rule.original()),
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        if dir == repository {
            break;
        }
    }
    false
}
/// Whether an ignore pattern over a directory's contents names that
/// directory literally, as `logs/*` or `/build/**` do.
fn names_directory(pattern: &str) -> bool {
    let anchored = pattern.trim_start_matches('/');
    anchored
        .strip_suffix("/**")
        .or_else(|| anchored.strip_suffix("/*"))
        .is_some_and(|stem| !stem.is_empty() && !stem.contains(['*', '?', '[']))
}
/// Visit files under `root` in name order, honoring the repository's ignore
/// files as Git does, but not hidden files, symlinks, or private trees.
fn walk(
    root: &Path,
    cancelled: &AtomicBool,
    visit: &mut impl FnMut(&str, &Path) -> Result<bool>,
) -> Result<()> {
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_global(false)
        .parents(!ignored_by_parents(root))
        .follow_links(false)
        .sort_by_file_name(std::ffi::OsStr::cmp)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|kind| kind.is_dir())
                || !matches!(
                    entry.file_name().to_str(),
                    Some(".git" | "node_modules" | ".agi.local")
                )
        })
        .build();
    for entry in walker {
        if cancelled.load(Ordering::Acquire) {
            return Err(ToolError("search interrupted".into()));
        }
        // an unreadable directory or ignore file below the root skips only
        // its own entries.
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(path);
        let relative = if relative.as_os_str().is_empty() {
            ".".into()
        } else {
            relative.to_string_lossy()
        };
        if !visit(&relative, path)? {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_literal_directory_pattern_names_one() {
        for (pattern, named) in [
            ("logs/*", true),
            ("/build/**", true),
            ("a/b/*", true),
            ("*", false),
            ("**/*", false),
            ("/logs", false),
            ("*.log", false),
            ("cache-*/*", false),
        ] {
            assert_eq!(names_directory(pattern), named, "{pattern}");
        }
    }

    #[test]
    fn whole_file_prefilter_admits_every_file_with_a_matching_line() {
        let files = [
            "alpha\nbeta\n",
            "x\n\nfoo bar\nbaz",
            "tab\there\nend",
            "ünï cödé\nword",
            "",
        ];
        let queries = [
            "^beta$", "^$", "foo$", "bar", r"\bbar\b", "^b", "a$", "é$", r"^\s*$", "^", "z$",
            r"(?m)^x$", "(?i)BETA",
        ];
        for pattern in queries {
            let query = Regex::new(pattern).unwrap();
            let prefilter = whole_file(pattern).expect("line anchors only");
            for text in files {
                if text.lines().any(|line| query.is_match(line)) {
                    assert!(prefilter.is_match(text), "{pattern:?} in {text:?}");
                }
            }
        }
        for pattern in [r"\Abeta", r"beta\z", "(?-m)^x"] {
            assert!(whole_file(pattern).is_none(), "{pattern:?}");
        }
    }
}
