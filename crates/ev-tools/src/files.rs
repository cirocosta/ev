pub mod coordination;
mod csv_header;

use crate::{MAX_OUTPUT, Result, Returns, ToolError, ToolResult, cut, resolve};
use ev_protocol::{DiffFacts, EditFacts, Facts, Hunk, ReadFacts};
use serde::Deserialize;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_FILE: u64 = 16 << 20;
/// From this size a version's hash runs beside the diff on another thread.
const PARALLEL_HASH: usize = 64 << 10;
/// The lines of a page leave room for what follows them, so that the cap
/// on a result never takes a line the hint and facts claim.
const PAGE_BYTES: usize = MAX_OUTPUT - 128;
/// The most a line number and its separators add to a line.
const LINE_HEADER: usize = 24;
/// The most of one line a direct read shows. It spans a JSON record's shape
/// or a long source line, and keeps a minified file from spending a page.
const MAX_LINE: usize = 4 << 10;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadArgs {
    path: String,
    #[serde(default, deserialize_with = "present_line")]
    start_line: Option<u64>,
    #[serde(default, deserialize_with = "present_line")]
    line_count: Option<u64>,
    #[serde(default)]
    format: Option<ReadFormat>,
}

// distinguish omitted windows from explicit zero without accepting null.
fn present_line<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer).map(Some)
}

impl ReadArgs {
    pub(crate) fn validate(&self) -> Result<()> {
        if matches!(self.format, Some(ReadFormat::CsvHeader))
            && (self.start_line.is_some_and(|start| start != 1) || self.line_count.is_some())
        {
            return Err(ToolError(format!(
                "{}: csv_header requires the whole file: start at line 1 and omit line_count",
                self.path
            )));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReadFormat {
    CsvHeader,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteArgs {
    pub path: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditArgs {
    pub path: String,
    #[serde(default)]
    old_string: String,
    #[serde(default)]
    new_string: String,
    /// Several replacements, applied in order to one text and written once.
    #[serde(default)]
    edits: Option<Vec<Replacement>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    old_string: String,
    new_string: String,
}
impl EditArgs {
    /// The replacements in order, from either form but not both.
    pub(crate) fn hunks(&self) -> Result<Vec<(&str, &str)>> {
        let hunks: Vec<_> = match &self.edits {
            None => vec![(self.old_string.as_str(), self.new_string.as_str())],
            Some(edits) if edits.is_empty() => {
                return Err(ToolError("edits must hold at least one edit".into()));
            }
            Some(edits) if self.old_string.is_empty() && self.new_string.is_empty() => edits
                .iter()
                .map(|h| (h.old_string.as_str(), h.new_string.as_str()))
                .collect(),
            Some(_) => {
                return Err(ToolError(
                    "pass old_string and new_string, or edits, not both".into(),
                ));
            }
        };
        if hunks.iter().any(|(old, _)| old.is_empty()) {
            return Err(ToolError("old_string must not be empty".into()));
        }
        Ok(hunks)
    }
}

pub fn read_text(path: &Path) -> Result<String> {
    read_text_limit(path, MAX_FILE)
}

pub(crate) fn read_text_limit(path: &Path, limit: u64) -> Result<String> {
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(nix::libc::O_NONBLOCK);
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(ToolError(format!(
            "{} is not a regular file of at most {limit} bytes",
            path.display()
        )));
    }
    // a sized buffer avoids regrowing; the file may still change size.
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).map_or(0, |n| n + 1));
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || memchr::memchr(0, &bytes).is_some() {
        return Err(ToolError(format!(
            "{} is not UTF-8 text of at most {limit} bytes",
            path.display()
        )));
    }
    String::from_utf8(bytes).map_err(|_| ToolError(format!("{} is not UTF-8 text", path.display())))
}

pub(crate) fn read(
    directory: &Path,
    a: ReadArgs,
    observations: &std::sync::Arc<std::sync::Mutex<coordination::Observations>>,
) -> Result<ToolResult> {
    read_window(directory, a, Returns::Text, observations).map(|(result, _)| result)
}

/// Also returns the exact, unnumbered window for code mode, when structured.
pub(crate) fn read_window(
    directory: &Path,
    a: ReadArgs,
    returns: Returns,
    observations: &std::sync::Arc<std::sync::Mutex<coordination::Observations>>,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let (result, data, seen) = read_unrecorded(directory, a, returns, observations)?;
    if let Some(seen) = seen {
        seen.commit();
    }
    Ok((result, data))
}

/// A deferred reply may never reach its program, so this leaves recording what
/// the read showed to whoever publishes it.
pub(crate) fn read_unrecorded(
    directory: &Path,
    a: ReadArgs,
    returns: Returns,
    observations: &std::sync::Arc<std::sync::Mutex<coordination::Observations>>,
) -> Result<(
    ToolResult,
    Option<serde_json::Value>,
    Option<coordination::Seen>,
)> {
    a.validate()?;
    let path = resolve(directory, &a.path);
    let given = a.path.clone();
    let target = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let read = coordination::coordinate(&target, |key| {
        if matches!(a.format, Some(ReadFormat::CsvHeader)) {
            let (result, data) = csv_header::read(&path, key, returns)?;
            // parsed values do not establish a text read for a later edit.
            return Ok((result, data, None));
        }
        let (result, data, whole) = read_lines(directory, key, a, returns)?;
        let seen = result
            .facts
            .as_ref()
            .and_then(|facts| facts.read.as_ref())
            .filter(|read| read.end > 0 || read.total == 0)
            .map(|read| {
                let complete = (read.start == 1 || read.total == 0) && whole >= read.total;
                coordination::Seen::new(observations, key, complete)
            });
        Ok((result, data, seen))
    });
    naming(&given, &path, read.and_then(|read| read))
}

/// Puts the file as the caller gave it first in an error, so that a failed
/// row or batch says which file. An error naming its whole path needs no more.
fn naming<T>(given: &str, path: &Path, result: Result<T>) -> Result<T> {
    result.map_err(|ToolError(error)| {
        if error.contains(&*path.to_string_lossy()) {
            ToolError(error)
        } else {
            ToolError(format!("{given}: {error}"))
        }
    })
}

/// The lines of a file as a read shows them.
struct Page {
    text: String,
    /// The last line shown.
    end: u64,
    /// The first line whose end was cut off.
    first_cut: Option<u64>,
}

/// Number lines `start` to `end` of a file of `total`; `lines` begins with
/// them. The model's page cuts long lines and ends at its size limit.
fn numbered(lines: &str, start: u64, mut end: u64, total: u64, returns: Returns) -> Page {
    let count = usize::try_from(end - start + 1).expect("bounded page length");
    let mut text = String::new();
    let mut first_cut = None;
    // presentation keeps the ordinary page size even when data does not.
    let shown = count.min(2000);
    for (offset, line) in lines.split_terminator('\n').take(shown).enumerate() {
        let index = start + offset as u64;
        // a program reads the exact window, not this text.
        let kept = if returns == Returns::Text {
            cut(line, MAX_LINE)
        } else {
            line
        };
        let note = if kept.len() < line.len() {
            first_cut.get_or_insert(index);
            format!(
                "[line {index}: first {} of {} bytes. For all of it: sed -n '{index}p', or read it in a program: data.content]\n",
                kept.len(),
                line.len()
            )
        } else {
            String::new()
        };
        // the first line always fits, so a page always advances.
        if returns == Returns::Text
            && text.len() + kept.len() + LINE_HEADER + note.len() > PAGE_BYTES
        {
            end = index - 1;
            break;
        }
        let _ = writeln!(text, "{index}: {kept}");
        text.push_str(&note);
    }
    if shown < count {
        let _ = writeln!(text, "[the program read lines {start}-{end}]");
    } else if end < total {
        let _ = writeln!(text, "[more lines available; next start_line={}]", end + 1);
    }
    Page {
        text,
        end,
        first_cut,
    }
}

/// Also returns the last line the read showed whole with all before it.
fn read_lines(
    directory: &Path,
    target: &Path,
    a: ReadArgs,
    returns: Returns,
) -> Result<(ToolResult, Option<serde_json::Value>, u64)> {
    let path = resolve(directory, a.path);
    let text = read_text(target).map_err(|original| {
        if fs::metadata(target).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            && let Some(hint) = path_hint(&path)
        {
            return ToolError(format!("{original}\n{hint}"));
        }
        original
    })?;
    let start = a.start_line.unwrap_or_default().max(1);
    // a program's data never reaches the model: it reads to the end by
    // default and past the page size, bounded by the data limit.
    let count = match (a.line_count.unwrap_or_default(), returns) {
        (0, Returns::Data) => u64::MAX,
        (n, Returns::Data) => n,
        (0, Returns::Text) => 200,
        (n, Returns::Text) => n.min(2000),
    };
    let total = line_count(&text) as u64;
    let mut window = "";
    let page = if start > total {
        Page {
            text: format!("[the file has {total} lines]"),
            end: 0,
            first_cut: None,
        }
    } else {
        let end = start.saturating_add(count - 1).min(total);
        let skip = usize::try_from(start - 1).expect("bounded file line index");
        let from = skip_lines(&text, 0, skip);
        if returns == Returns::Data {
            let count = usize::try_from(end - start + 1).expect("bounded page length");
            window = &text[from..skip_lines(&text, from, count)];
            if window.len() > crate::codemode::MAX_DATA {
                return Err(ToolError(oversized(&path, start, end, total, window.len())));
            }
        }
        numbered(&text[from..], start, end, total, returns)
    };
    let facts = ReadFacts {
        path: path.display().to_string(),
        start,
        end: page.end,
        total,
    };
    let data = (returns == Returns::Data).then(|| {
        serde_json::json!({
            "path": facts.path,
            "content": window,
            "start_line": start,
            "end_line": facts.end,
            "total_lines": total,
            // a start past the end has nothing more to page to.
            "truncated": start <= total && facts.end < total,
        })
    });
    let whole = page.first_cut.map_or(page.end, |line| line - 1);
    Ok((
        ToolResult {
            text: page.text,
            facts: Some(Facts {
                read: Some(facts),
                ..Facts::default()
            }),
            ..ToolResult::default()
        },
        data,
        whole,
    ))
}

/// Why a program cannot read this window, and what it can read instead.
fn oversized(path: &Path, start: u64, end: u64, total: u64, size: usize) -> String {
    let limit = crate::codemode::MAX_DATA;
    let remedy = if start == end {
        "windows are whole lines, so use shell: jq, python3, head -c"
    } else {
        "select fewer lines with start_line and line_count"
    };
    format!(
        "{}: lines {start}-{end} of {total} are {size} bytes, over a program's {limit} byte limit; {remedy}",
        path.display()
    )
}

/// The lines `split_terminator('\n')` yields, counted without visiting each.
fn line_count(text: &str) -> usize {
    newlines(text.as_bytes()) + usize::from(!text.is_empty() && !text.ends_with('\n'))
}

/// The offset just past the `lines`-th newline at or after `from`, or the end.
fn skip_lines(text: &str, from: usize, mut lines: usize) -> usize {
    let mut at = from;
    // counting a chunk is several times faster than visiting its lines.
    for chunk in text.as_bytes()[from..].chunks(64 << 10) {
        if lines == 0 {
            return at;
        }
        let found = newlines(chunk);
        if found >= lines {
            let index = memchr::memchr_iter(b'\n', chunk)
                .nth(lines - 1)
                .expect("the chunk has enough newlines");
            return at + index + 1;
        }
        lines -= found;
        at += chunk.len();
    }
    if lines == 0 { at } else { text.len() }
}

fn newlines(bytes: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', bytes).count()
}

pub(crate) fn write(
    directory: &Path,
    a: WriteArgs,
    observations: &std::sync::Mutex<coordination::Observations>,
) -> Result<ToolResult> {
    let path = resolve(directory, &a.path);
    let given = a.path.clone();
    let written = coordination::coordinate(&path, |key| {
        // a missing file has nothing to clobber, and the next write holds what
        // this one wrote, so neither needs a read.
        if !fs::symlink_metadata(key).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            coordination::check(observations, key)?;
        }
        replace_file(directory, a).inspect(|_| coordination::observed(observations, key))
    });
    naming(&given, &path, written.and_then(|written| written))
}

fn replace_file(directory: &Path, a: WriteArgs) -> Result<ToolResult> {
    let path = resolve(directory, a.path);
    let before = read_text(&path);
    let created =
        fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    // a dangling link has no target left holding old content.
    let link = fs::read_link(&path).ok().filter(|_| path.exists());
    atomic_write(&path, &a.content)?;
    let mut facts = edit_facts(&path, before.as_deref().unwrap_or(""), &a.content, created);
    if before.is_err() && !created {
        facts.diff = None;
        if let Some(edit) = &mut facts.edit {
            edit.before_hash.clear();
        }
    }
    let mut text = format!("wrote {} bytes to {}", a.content.len(), path.display());
    if let Some(link) = link {
        let _ = write!(
            text,
            "; this replaced a link to {}, which keeps its old content",
            link.display()
        );
    }
    Ok(ToolResult {
        text,
        facts: Some(facts),
        ..ToolResult::default()
    })
}

pub(crate) fn edit(
    directory: &Path,
    a: &EditArgs,
    observations: &std::sync::Mutex<coordination::Observations>,
) -> Result<ToolResult> {
    let path = resolve(directory, &a.path);
    let edited = fs::canonicalize(&path)
        .map_err(ToolError::from)
        .and_then(|target| {
            coordination::coordinate(&target, |key| {
                coordination::check_edit(observations, key)?;
                apply_hunks(directory, key, a)
            })?
        });
    naming(&a.path, &path, edited)
}

fn apply_hunks(directory: &Path, target: &Path, a: &EditArgs) -> Result<ToolResult> {
    let hunks = a.hunks()?;
    let path = resolve(directory, &a.path);
    let before = read_text(target)?;
    let mut after = before.clone();
    for (index, (old, new)) in hunks.iter().enumerate() {
        let at = find_once(&after, old).map_err(|ToolError(error)| {
            ToolError(if a.edits.is_none() {
                error
            } else {
                format!("edit {}: {error}", index + 1)
            })
        })?;
        after.replace_range(at..at + old.len(), new);
    }
    atomic_write(target, &after)?;
    let text = if a.edits.is_none() {
        format!("edited {}", path.display())
    } else {
        format!("edited {} ({} edits)", path.display(), hunks.len())
    };
    Ok(ToolResult {
        text,
        facts: Some(edit_facts(&path, &before, &after, false)),
        ..ToolResult::default()
    })
}

/// Where the only occurrence of `old` in `text` starts.
fn find_once(text: &str, old: &str) -> Result<usize> {
    // overlapping occurrences are ambiguous too; str::matches skips them.
    // Two linear searches decide; only an error counts them all.
    let second = |first: usize| {
        let next = first + text[first..].chars().next().map_or(1, char::len_utf8);
        text[next..].contains(old)
    };
    match text.find(old) {
        Some(first) if !second(first) => Ok(first),
        Some(_) => {
            let n = text
                .char_indices()
                .filter(|(index, _)| text[*index..].starts_with(old))
                .count();
            Err(ToolError(format!(
                "old_string occurs {n} times; include more context"
            )))
        }
        None if old.contains('\n') && text.contains(&old.replace('\n', "\r\n")) => {
            Err(ToolError(
                "old_string was not found; this file ends its lines with CRLF, so old_string must too, and new_string should"
                    .into(),
            ))
        }
        None => Err(ToolError("old_string was not found".into())),
    }
}

/// Replace the directory entry, preserving the existing target's mode.
/// Edits canonicalize symlinks before calling this function; writes replace the link.
pub fn atomic_write(path: &Path, content: &str) -> Result<()> {
    refuse_read_only(path, rustix::process::geteuid().as_raw())?;
    let parent = path
        .parent()
        .ok_or_else(|| ToolError("file has no parent directory".into()))?;
    fs::create_dir_all(parent)?;
    let existing = fs::metadata(path).ok();
    let mode = existing
        .as_ref()
        .map_or(0o644, |m| m.permissions().mode() & 0o777);
    let (temp_path, mut temp) = loop {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".ev-write-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| -> Result<()> {
        temp.write_all(content.as_bytes())?;
        if existing.is_some() {
            temp.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        drop(temp);
        fs::rename(&temp_path, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(temp_path);
    result
}

/// A rename needs only the directory's permission, so it would replace a file
/// that a shell's write to it would be refused. Nothing has happened yet. The
/// mode of `user`'s own file states intent. Another owner's says nothing of the
/// sort, as with a container's file in a project, and `user` could not chmod it.
fn refuse_read_only(path: &Path, user: u32) -> Result<()> {
    if let Ok(metadata) = fs::metadata(path)
        && (metadata.uid() == user || path.is_symlink())
        && nix::unistd::access(path, nix::unistd::AccessFlags::W_OK).is_err()
    {
        return Err(ToolError(format!(
            "read-only (mode {:04o})",
            metadata.permissions().mode() & 0o7777
        )));
    }
    Ok(())
}

/// The first 8 bytes of the content's SHA-256, in hex.
pub fn content_hash(content: &str) -> String {
    // ring's assembly is about twice as fast as sha2 without SHA extensions.
    let digest = ring::digest::digest(&ring::digest::SHA256, content.as_bytes());
    digest.as_ref()[..8]
        .iter()
        .fold(String::with_capacity(16), |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        })
}

/// Runs `work` while hashing both versions. Hashing dominates the facts of a
/// large edit, so a large version hashes on its own scoped thread.
fn hashing<T>(before: &str, after: &str, work: impl FnOnce() -> T) -> (String, String, T) {
    std::thread::scope(|scope| {
        let before_job = spawn_hash(scope, before);
        let after_job = spawn_hash(scope, after);
        let output = work();
        (
            join_hash(before_job, before),
            join_hash(after_job, after),
            output,
        )
    })
}

fn spawn_hash<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    text: &'scope str,
) -> Option<std::thread::ScopedJoinHandle<'scope, String>> {
    if text.len() < PARALLEL_HASH {
        return None;
    }
    // without a thread, the caller hashes inline.
    std::thread::Builder::new()
        .name("ev-hash".into())
        .spawn_scoped(scope, move || content_hash(text))
        .ok()
}

fn join_hash(job: Option<std::thread::ScopedJoinHandle<'_, String>>, text: &str) -> String {
    job.map_or_else(
        || content_hash(text),
        |job| job.join().expect("hashing does not panic"),
    )
}

pub fn edit_facts(path: &Path, before: &str, after: &str, created: bool) -> Facts {
    let (edit, diff) = facts(path, before, after, created, true);
    Facts {
        edit: Some(edit),
        diff,
        ..Facts::default()
    }
}

/// The edit facts without the hunks: a human save journals only counts.
pub fn edit_summary(path: &Path, before: &str, after: &str, created: bool) -> EditFacts {
    facts(path, before, after, created, false).0
}

fn facts(
    path: &Path,
    before: &str,
    after: &str,
    created: bool,
    hunks: bool,
) -> (EditFacts, Option<DiffFacts>) {
    let (before_hash, after_hash, (added, removed, diff)) =
        hashing(before, after, || line_diff(path, before, after, hunks));
    let edit = EditFacts {
        path: path.display().to_string(),
        added,
        removed,
        created,
        before_hash,
        after_hash,
        before: if !created && before.len() <= (256 << 10) {
            before.into()
        } else {
            String::new()
        },
    };
    (edit, diff)
}

/// added and removed lines with the same distance budget as a full diff.
pub fn edit_counts(before: &str, after: &str) -> (u64, u64) {
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let (head, tail) = common(&old, &new);
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    // every shortest script has the same counts, regardless of tie-breaking.
    let (added, removed) = distance(a, b, |_| {}).map_or((b.len(), a.len()), |distance| {
        let removed = (distance + a.len() - b.len()) / 2;
        (distance - removed, removed)
    });
    (added as u64, removed as u64)
}

/// added and removed line counts, with patch hunks when requested.
fn line_diff(path: &Path, before: &str, after: &str, hunks: bool) -> (u64, u64, Option<DiffFacts>) {
    if !hunks {
        let (added, removed) = edit_counts(before, after);
        return (added, removed, None);
    }
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let script = edit_script(&old, &new);
    let (added, removed) = script.iter().fold((0, 0), |(added, removed), op| {
        (
            added + u64::from(*op == b'+'),
            removed + u64::from(*op == b'-'),
        )
    });
    (added, removed, Some(diff_facts(path, &old, &new, &script)))
}

/// The lengths of the common prefix and suffix of lines.
fn common(before: &[&str], after: &[&str]) -> (usize, usize) {
    let head = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (head, tail)
}
fn edit_script(before: &[&str], after: &[&str]) -> Vec<u8> {
    let (head, tail) = common(before, after);
    let (a, b) = (
        &before[head..before.len() - tail],
        &after[head..after.len() - tail],
    );
    let mut trace = Vec::<Vec<isize>>::new();
    let mut script = vec![b'='; head];
    script.extend(match distance(a, b, |row| trace.push(row.to_vec())) {
        Some(distance) => backtrack(
            &trace,
            a.len().cast_signed(),
            b.len().cast_signed(),
            distance,
        ),
        None => [vec![b'-'; a.len()], vec![b'+'; b.len()]].concat(),
    });
    script.extend(std::iter::repeat_n(b'=', tail));
    script
}
/// The Myers edit distance within its budget, passing each finished
/// frontier row to `row`; none means a replacement of all of both.
// Myers uses conventional diagonal and coordinate names; slice bounds constrain all indices.
#[allow(clippy::many_single_char_names)]
fn distance(a: &[&str], b: &[&str], mut row: impl FnMut(&[isize])) -> Option<usize> {
    let limit = (a.len() + b.len()).min(1000);
    // no script is shorter than the change in length; equal can still fit.
    if a.is_empty() || b.is_empty() || a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let offset = limit.cast_signed() + 1;
    let mut frontier = vec![0isize; 2 * limit + 3];
    for distance in 0..=limit {
        let d = distance.cast_signed();
        for k in (-d..=d).step_by(2) {
            let i = (offset + k).cast_unsigned();
            let mut x = frontier[i + 1];
            if k != -d && (k == d || frontier[i - 1] >= frontier[i + 1]) {
                x = frontier[i - 1] + 1;
            }
            let mut y = x - k;
            while x < a.len().cast_signed()
                && y < b.len().cast_signed()
                && a[x.cast_unsigned()] == b[y.cast_unsigned()]
            {
                x += 1;
                y += 1;
            }
            frontier[i] = x;
            if x >= a.len().cast_signed() && y >= b.len().cast_signed() {
                return Some(distance);
            }
        }
        row(&frontier[(offset - d).cast_unsigned()..=(offset + d).cast_unsigned()]);
    }
    None
}
fn backtrack(trace: &[Vec<isize>], mut x: isize, mut y: isize, distance: usize) -> Vec<u8> {
    let mut script = Vec::new();
    for distance in (1..=distance).rev() {
        let d = distance.cast_signed();
        let previous = &trace[distance - 1];
        let at = |k: isize| previous[(k + d - 1).cast_unsigned()];
        let k = x - y;
        let previous_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let previous_x = at(previous_k);
        let snake = (x - previous_x).min(y - (previous_x - previous_k));
        script.extend(std::iter::repeat_n(b'=', snake.cast_unsigned()));
        script.push(if x - snake == previous_x { b'+' } else { b'-' });
        x = previous_x;
        y = previous_x - previous_k;
    }
    script.extend(std::iter::repeat_n(b'=', x.cast_unsigned()));
    script.reverse();
    script
}
fn diff_facts(path: &Path, old: &[&str], new: &[&str], script: &[u8]) -> DiffFacts {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, op) in script.iter().enumerate() {
        if *op == b'=' {
            continue;
        }
        let start = i.saturating_sub(3);
        let end = (i + 4).min(script.len());
        if let Some(last) = spans.last_mut()
            && start <= last.1
        {
            last.1 = end;
            continue;
        }
        spans.push((start, end));
    }
    let mut facts = DiffFacts {
        path: path.display().to_string(),
        ..DiffFacts::default()
    };
    let (mut cursor, mut o, mut n, mut room) = (0, 0, 0, 500);
    // hunks only move forward, so one pass finds every hunk's section line.
    let (mut scanned, mut section_line) = (0, None);
    for (start, end) in spans {
        while cursor < start {
            if script[cursor] != b'+' {
                o += 1;
            }
            if script[cursor] != b'-' {
                n += 1;
            }
            cursor += 1;
        }
        let (old_start, new_start) = (o, n);
        if let Some(found) = old[scanned..o].iter().rposition(|line| {
            line.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
        }) {
            section_line = Some(old[scanned + found]);
        }
        scanned = o;
        let section = section_line.map_or(String::new(), |line| cut(line.trim_end(), 80).into());
        let mut hunk = Hunk {
            section,
            ..Hunk::default()
        };
        for op in &script[start..end] {
            let (prefix, line) = match op {
                b'=' => {
                    let line = old[o];
                    o += 1;
                    n += 1;
                    (' ', line)
                }
                b'-' => {
                    let line = old[o];
                    o += 1;
                    ('-', line)
                }
                _ => {
                    let line = new[n];
                    n += 1;
                    ('+', line)
                }
            };
            if room == 0 {
                facts.more += 1;
            } else {
                room -= 1;
                hunk.lines.push(format!(
                    "{prefix}{}",
                    cut(line.trim_end_matches(['\r', '\n']), 999)
                ));
            }
        }
        cursor = end;
        hunk.old_lines = (o - old_start) as u64;
        hunk.new_lines = (n - new_start) as u64;
        hunk.old_start = old_start as u64 + u64::from(hunk.old_lines > 0);
        hunk.new_start = new_start as u64 + u64::from(hunk.new_lines > 0);
        if !hunk.lines.is_empty() {
            facts.hunks.push(hunk);
        }
    }
    facts
}

fn path_hint(path: &Path) -> Option<String> {
    let mut ancestor = path.parent()?;
    for _ in 0..6 {
        match fs::read_dir(ancestor) {
            Ok(entries) => {
                let mut names = entries
                    .take(32)
                    .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                    .collect::<std::io::Result<Vec<_>>>()
                    .ok()?;
                names.sort();
                let mut hint = format!(
                    "discovery hint: inspect ancestor {}; ",
                    serde_json::to_string(&ancestor.display().to_string()).ok()?
                );
                let suffix = ". Use directory discovery to choose a path; no file was substituted.";
                if hint.len() + suffix.len() + 10 > 1024 {
                    return None;
                }
                if names.is_empty() {
                    hint.push_str("no entries");
                } else {
                    hint.push_str("sample entries (sorted bounded sample): ");
                    let mut shown = 0;
                    for name in names.iter().take(5) {
                        let quoted = serde_json::to_string(name).ok()?;
                        let separator = if shown == 0 { "" } else { ", " };
                        if hint.len() + separator.len() + quoted.len() + suffix.len() > 1024 {
                            break;
                        }
                        hint.push_str(separator);
                        hint.push_str(&quoted);
                        shown += 1;
                    }
                    if shown == 0 {
                        hint.push_str("[names omitted to keep hint bounded]");
                    }
                }
                hint.push_str(suffix);
                return (hint.len() <= 1024).then_some(hint);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ancestor = ancestor.parent()?,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_read_only_mode_of_ones_own_refuses_a_replacement() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        // root writes through any mode, so nothing here is read-only to it.
        if OpenOptions::new().write(true).open(&path).is_ok() {
            return;
        }
        let owner = rustix::process::geteuid().as_raw();
        let other = owner + 1;
        assert!(refuse_read_only(&path, owner).is_err());
        // to anyone else it is a file they could never chmod.
        assert!(refuse_read_only(&path, other).is_ok());
        // a link's read-only target stays refused, whoever owns it.
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(refuse_read_only(&link, other).is_err());
    }

    fn counts(before: &str, after: &str) -> (u64, u64) {
        let path = Path::new("f");
        let full = edit_facts(path, before, after, false).edit.unwrap();
        let summary = edit_summary(path, before, after, false);
        assert_eq!(summary, full, "{before:?} -> {after:?}");
        let counts = edit_counts(before, after);
        assert_eq!(counts, (full.added, full.removed));
        counts
    }

    #[test]
    fn edit_summary_keeps_the_replacement_past_the_budget() {
        // one shared line inside the change: within the budget the diff
        // keeps it, past it the whole middle is replaced.
        let around = |lines: usize| {
            let side = |line: &str| line.repeat(lines / 2);
            format!(
                "{}shared\n{}",
                side("x\n"),
                side("y\n") + &"z\n".repeat(lines % 2)
            )
        };
        assert_eq!(counts("shared\n", &around(1000)), (1000, 0));
        assert_eq!(counts(&around(1000), "shared\n"), (0, 1000));
        assert_eq!(counts("shared\n", &around(999)), (999, 0));
        assert_eq!(counts("shared\n", &around(1001)), (1002, 1));
        assert_eq!(counts(&around(1001), "shared\n"), (1, 1002));
        let side = |line: &str| line.repeat(260);
        let before = format!("head\n{}common\n{}tail", side("before\n"), side("before\n"));
        let after = format!("head\n{}common\n{}tail", side("after\n"), side("after\n"));
        assert_eq!(counts(&before, &after), (521, 521));
        // rewrites of equal length below, at and past the distance budget.
        for lines in [499, 500, 501] {
            let before = format!("head\n{}tail", "before\n".repeat(lines));
            let after = format!("head\n{}tail", "after\n".repeat(lines));
            assert_eq!(counts(&before, &after), (lines as u64, lines as u64));
        }
    }
}
