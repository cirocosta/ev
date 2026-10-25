use crate::{Result, ToolError, ToolResult, cut, resolve};
use ev_protocol::{DiffFacts, EditFacts, Facts, Hunk, ReadFacts};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_FILE: u64 = 16 << 20;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadArgs {
    path: String,
    #[serde(default)]
    start_line: u64,
    #[serde(default)]
    line_count: u64,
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
    pub old_string: String,
    new_string: String,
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
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return Err(ToolError(format!(
            "{} is not UTF-8 text of at most {limit} bytes",
            path.display()
        )));
    }
    String::from_utf8(bytes).map_err(|_| ToolError(format!("{} is not UTF-8 text", path.display())))
}

pub(crate) fn read(directory: &Path, a: ReadArgs) -> Result<ToolResult> {
    read_window(directory, a, false).map(|(result, _)| result)
}

/// Also returns the exact, unnumbered window for code mode when `data` is set.
pub(crate) fn read_window(
    directory: &Path,
    a: ReadArgs,
    data: bool,
) -> Result<(ToolResult, Option<serde_json::Value>)> {
    let path = resolve(directory, a.path);
    let text = read_text(&path).map_err(|original| {
        if fs::metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            && let Some(hint) = path_hint(&path)
        {
            return ToolError(format!("{original}\n{hint}"));
        }
        original
    })?;
    let start = a.start_line.max(1);
    // a program's data never reaches the model: it reads to the end by
    // default and past the page size, bounded by the data limit.
    let count = match (a.line_count, data) {
        (0, true) => u64::MAX,
        (n, true) => n,
        (0, false) => 200,
        (n, false) => n.min(2000),
    };
    let total = text.split_terminator('\n').count() as u64;
    let mut facts = ReadFacts {
        path: path.display().to_string(),
        start,
        total,
        end: 0,
    };
    let mut output = String::new();
    let mut window = "";
    if start > total {
        output = format!("[the file has {total} lines]");
    } else {
        let end = start.saturating_add(count - 1).min(total);
        facts.end = end;
        let skip = usize::try_from(start - 1).expect("bounded file line index");
        let count = usize::try_from(end - start + 1).expect("bounded page length");
        if data {
            window = line_window(&text, skip, count);
        }
        // presentation keeps the ordinary page size even when data does not.
        let shown = count.min(2000);
        for (offset, line) in text
            .split_terminator('\n')
            .skip(skip)
            .take(shown)
            .enumerate()
        {
            let index = start + offset as u64;
            let _ = writeln!(output, "{index}: {line}");
        }
        if shown < count {
            let _ = writeln!(output, "[the program read lines {start}-{end}]");
        } else if end < total {
            let _ = writeln!(
                output,
                "[more lines available; next start_line={}]",
                end + 1
            );
        }
    }
    let data = data.then(|| {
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
    Ok((
        ToolResult {
            text: output,
            facts: Some(Facts {
                read: Some(facts),
                ..Facts::default()
            }),
            ..ToolResult::default()
        },
        data,
    ))
}

/// The bytes of `count` lines after `skip`, with their original endings.
fn line_window(text: &str, skip: usize, count: usize) -> &str {
    let mut ends = text.match_indices('\n').map(|(i, _)| i + 1);
    let start = if skip == 0 {
        0
    } else {
        ends.nth(skip - 1).unwrap_or(text.len())
    };
    let end = ends.nth(count - 1).unwrap_or(text.len());
    &text[start..end]
}

pub(crate) fn write(directory: &Path, a: WriteArgs) -> Result<ToolResult> {
    let path = resolve(directory, a.path);
    let before = read_text(&path);
    let created =
        fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    atomic_write(&path, &a.content)?;
    let mut facts = edit_facts(&path, before.as_deref().unwrap_or(""), &a.content, created);
    if before.is_err() && !created {
        facts.diff = None;
        if let Some(edit) = &mut facts.edit {
            edit.before_hash.clear();
        }
    }
    Ok(ToolResult {
        text: format!("wrote {} bytes to {}", a.content.len(), path.display()),
        facts: Some(facts),
        ..ToolResult::default()
    })
}

pub(crate) fn edit(directory: &Path, a: EditArgs) -> Result<ToolResult> {
    if a.old_string.is_empty() {
        return Err(ToolError("old_string must not be empty".into()));
    }
    let path = resolve(directory, a.path);
    let target = fs::canonicalize(&path)?;
    let before = read_text(&target)?;
    // overlapping occurrences are ambiguous too; str::matches skips them.
    // Two linear searches decide; only an error counts them all.
    let second = |first: usize| {
        let next = first + before[first..].chars().next().map_or(1, char::len_utf8);
        before[next..].find(a.old_string.as_str()).is_some()
    };
    let occurrences = match before.find(a.old_string.as_str()) {
        None => 0,
        Some(first) if !second(first) => 1,
        Some(_) => before
            .char_indices()
            .filter(|(index, _)| before[*index..].starts_with(&a.old_string))
            .count(),
    };
    match occurrences {
        0 => return Err(ToolError("old_string was not found".into())),
        1 => {}
        n => {
            return Err(ToolError(format!(
                "old_string occurs {n} times; include more context"
            )));
        }
    }
    let after = before.replacen(&a.old_string, &a.new_string, 1);
    atomic_write(&target, &after)?;
    Ok(ToolResult {
        text: format!("edited {}", path.display()),
        facts: Some(edit_facts(&path, &before, &after, false)),
        ..ToolResult::default()
    })
}

/// Replace the directory entry, preserving the existing target's mode.
/// Edits canonicalize symlinks before calling this function; writes replace the link.
pub fn atomic_write(path: &Path, content: &str) -> Result<()> {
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

pub fn content_hash(content: &str) -> String {
    Sha256::digest(content.as_bytes())[..8].iter().fold(
        String::with_capacity(16),
        |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        },
    )
}

pub fn edit_facts(path: &Path, before: &str, after: &str, created: bool) -> Facts {
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let script = edit_script(&old, &new);
    let (added, removed) = script.iter().fold((0, 0), |(added, removed), op| {
        (
            added + u64::from(*op == b'+'),
            removed + u64::from(*op == b'-'),
        )
    });
    Facts {
        edit: Some(EditFacts {
            path: path.display().to_string(),
            added,
            removed,
            created,
            before_hash: content_hash(before),
            after_hash: content_hash(after),
            before: if !created && before.len() <= (256 << 10) {
                before.into()
            } else {
                String::new()
            },
        }),
        diff: Some(diff_facts(path, &old, &new, &script)),
        ..Facts::default()
    }
}

fn edit_script(before: &[&str], after: &[&str]) -> Vec<u8> {
    let head = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut script = vec![b'='; head];
    script.extend(middle(
        &before[head..before.len() - tail],
        &after[head..after.len() - tail],
    ));
    script.extend(std::iter::repeat_n(b'=', tail));
    script
}
fn replace(old: usize, new: usize) -> Vec<u8> {
    [vec![b'-'; old], vec![b'+'; new]].concat()
}
// Myers uses conventional diagonal and coordinate names; slice bounds constrain all indices.
#[allow(clippy::many_single_char_names)]
fn middle(a: &[&str], b: &[&str]) -> Vec<u8> {
    if a.is_empty() || b.is_empty() {
        return replace(a.len(), b.len());
    }
    let limit = (a.len() + b.len()).min(1000);
    let offset = limit.cast_signed() + 1;
    let mut frontier = vec![0isize; 2 * limit + 3];
    let mut trace = Vec::<Vec<isize>>::new();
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
                return backtrack(
                    &trace,
                    a.len().cast_signed(),
                    b.len().cast_signed(),
                    distance,
                );
            }
        }
        trace.push(frontier[(offset - d).cast_unsigned()..=(offset + d).cast_unsigned()].to_vec());
    }
    replace(a.len(), b.len())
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
        let section = old[..o]
            .iter()
            .rev()
            .find(|line| {
                line.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
            })
            .map_or(String::new(), |line| cut(line.trim_end(), 80).into());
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
