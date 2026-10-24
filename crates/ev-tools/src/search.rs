use crate::{Result, ToolError, ToolResult, cut, resolve};
use ev_protocol::{Facts, SearchFacts};
use regex::Regex;
use serde::Deserialize;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Returns code-mode data when `data` is set: `{matches, limited}`, where
/// each match path joins the search `path` so `read_file` accepts it.
pub(crate) fn glob(
    directory: &Path,
    a: &GlobArgs,
    cancelled: &AtomicBool,
    data: bool,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let matcher = glob_matcher(&a.pattern)?;
    collect(
        &resolve(directory, &a.path),
        &a.path,
        a.limit,
        cancelled,
        data,
        |relative, _| {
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
    data: bool,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let query =
        Regex::new(&a.query).map_err(|e| ToolError(format!("invalid regular expression: {e}")))?;
    let include = if a.include.is_empty() {
        None
    } else {
        Some(glob_matcher(&a.include)?)
    };
    collect(
        &resolve(directory, &a.path),
        &a.path,
        a.limit,
        cancelled,
        data,
        |relative, path| {
            if include.as_ref().is_some_and(|m| !m.matches(relative)) {
                return Ok(vec![]);
            }
            let Ok(text) = crate::files::read_text_limit(path, 4 << 20) else {
                return Ok(vec![]);
            };
            let mut found = Vec::new();
            for (index, line) in text.lines().enumerate() {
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
}
struct Matcher {
    regex: Regex,
    basename: bool,
}
impl Matcher {
    fn matches(&self, path: &str) -> bool {
        self.regex.is_match(if self.basename {
            path.rsplit('/').next().unwrap_or(path)
        } else {
            path
        })
    }
}
fn glob_matcher(pattern: &str) -> Result<Matcher> {
    if pattern.is_empty() {
        return Err(ToolError("empty pattern".into()));
    }
    let mut expression = String::from("^");
    let mut characters = pattern.chars().peekable();
    while let Some(c) = characters.next() {
        match c {
            '*' if characters.peek() == Some(&'*') => {
                characters.next();
                if characters.peek() == Some(&'/') {
                    characters.next();
                    expression.push_str("(.*/)?");
                } else {
                    expression.push_str(".*");
                }
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            c => expression.push_str(&regex::escape(&c.to_string())),
        }
    }
    expression.push('$');
    Ok(Matcher {
        regex: Regex::new(&expression).map_err(|e| ToolError(e.to_string()))?,
        basename: !pattern.contains('/'),
    })
}
fn collect(
    root: &Path,
    base: &str,
    limit: usize,
    cancelled: &AtomicBool,
    data: bool,
    mut matching: impl FnMut(&str, &Path) -> Result<Vec<Hit>>,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let limit = if limit == 0 { 200 } else { limit };
    let mut lines: Vec<Hit> = Vec::new();
    let mut facts = SearchFacts::default();
    walk(root, root, cancelled, &mut |relative, path| {
        let found = matching(relative, path)?;
        if !found.is_empty() {
            facts.files += 1;
        }
        lines.extend(found);
        if lines.len() >= limit {
            facts.limited = true;
            return Ok(false);
        }
        Ok(true)
    })?;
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
    let data = data.then(|| {
        let joined = |path: &str| {
            let base = base.trim_end_matches('/');
            if base.is_empty() || base == "." {
                path.to_string()
            } else {
                format!("{base}/{path}")
            }
        };
        let matches: Vec<serde_json::Value> = lines
            .iter()
            .map(|hit| match &hit.line {
                None => serde_json::Value::String(joined(&hit.path)),
                Some((number, text)) => {
                    serde_json::json!({"path": joined(&hit.path), "line": number, "text": text})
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
fn walk(
    root: &Path,
    path: &Path,
    cancelled: &AtomicBool,
    visit: &mut impl FnMut(&str, &Path) -> Result<bool>,
) -> Result<bool> {
    if cancelled.load(Ordering::Acquire) {
        return Err(ToolError("search interrupted".into()));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        if path != root
            && path
                .file_name()
                .is_some_and(|n| n == ".git" || n == "node_modules" || n == ".agi.local")
        {
            return Ok(true);
        }
        let mut entries = fs::read_dir(path)?.collect::<std::result::Result<Vec<_>, _>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            if !walk(root, &entry.path(), cancelled, visit)? {
                return Ok(false);
            }
        }
        Ok(true)
    } else if meta.is_file() {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let relative = if relative.as_os_str().is_empty() {
            ".".into()
        } else {
            relative.to_string_lossy()
        };
        visit(&relative, path)
    } else {
        Ok(true)
    }
}
