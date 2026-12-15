//! Plain scrollback layout; terminal controls are escaped at the output boundary.
use ev_protocol::ToolCall;
use std::fmt::Write as _;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Banner,
    Report,
    ShellOutput,
    Attention,
    Patch,
    Submission,
    User,
    // the suffix holds literal client notices outside the Markdown document.
    Assistant {
        source_bytes: usize,
        commentary: bool,
    },
    Context,
    Detail,
}

#[derive(Debug)]
pub(super) struct Block {
    pub kind: Kind,
    pub text: String,
}
impl Block {
    pub fn new(kind: Kind, text: String) -> Self {
        Self { kind, text }
    }
}

pub(super) fn assistant(text: &str, commentary: bool) -> (Kind, String) {
    let text = if text.trim().is_empty() { "" } else { text };
    let mut source = grapheme_prefix(text, 16 << 10);
    let omitted = &text[source.len()..];
    // Avoid leaving a partial table row, list item or command at the
    // cutoff when the preceding complete line is close by.
    if !omitted.is_empty()
        && !omitted.starts_with('\n')
        && !omitted.starts_with("\r\n")
        && let Some((complete, tail)) = source.rsplit_once('\n')
        && tail.len() <= 128
        && !complete.trim().is_empty()
    {
        source = &source[..=complete.len()];
    }
    while let Some(line) = source.strip_suffix('\n') {
        source = line.strip_suffix('\r').unwrap_or(line);
    }
    let mut rendered = source.trim_start_matches('\n').to_owned();
    let source_bytes = rendered.len();
    if !omitted.is_empty() {
        rendered.push_str("\n  ");
        rendered.push_str(super::replay::TRUNCATED);
    }
    (
        Kind::Assistant {
            source_bytes,
            commentary,
        },
        rendered,
    )
}

pub(super) fn attachments(text: &mut String, indent: &str, count: usize) {
    if count == 0 {
        return;
    }
    if !text.is_empty() {
        text.push('\n');
    }
    let suffix = if count == 1 { "" } else { "s" };
    let _ = write!(text, "{indent}[{count} attachment{suffix}]");
}

#[derive(Default)]
pub(super) struct Grouping(Option<Kind>);
impl Grouping {
    #[cfg(test)]
    pub fn append(&mut self, block: &Block, color: bool) -> String {
        self.append_at(block, color, None)
    }

    pub fn append_at(&mut self, block: &Block, color: bool, columns: Option<usize>) -> String {
        let dense = |kind| {
            matches!(kind, Kind::Detail | Kind::Context)
                || (columns.is_some()
                    && matches!(
                        kind,
                        Kind::Assistant {
                            commentary: true,
                            ..
                        }
                    ))
        };
        let separate = self
            .0
            .is_some_and(|previous| !(dense(previous) && dense(block.kind)));
        self.0 = Some(block.kind);
        let wrapped;
        let text = if let Some(width) = columns
            && matches!(block.kind, Kind::Submission | Kind::User)
        {
            wrapped = wrap_gutter(&block.text, width);
            &wrapped
        } else {
            &block.text
        };
        let rendered = match block.kind {
            Kind::Patch => text
                .lines()
                .enumerate()
                .map(|(i, line)| {
                    // the first two lines are the title and path, even for +file.
                    let style = match i {
                        0 => "1;36",
                        1 => "",
                        _ => diff_style(line),
                    };
                    format!("  {}", paint(line, style, color && !style.is_empty()))
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Kind::Report | Kind::Attention => report(text, columns, color, block.kind),
            Kind::ShellOutput => {
                let (title, body) = text.split_once('\n').unwrap_or((text, ""));
                let mut shown = report(title, columns, color, Kind::Report);
                super::output::append_rows(&mut shown, body, columns, color);
                shown
            }
            Kind::Banner => banner(text, columns, color),
            Kind::Submission if color && text.starts_with('>') => {
                format!("\x1b[1;36m>\x1b[0m{}", super::display_text(&text[1..]))
            }
            Kind::Context => text
                .split('\n')
                .map(|line| paint(line, "90", color))
                .collect::<Vec<_>>()
                .join("\n"),
            Kind::Detail => styled(text, color),
            Kind::Submission | Kind::User => super::display_text(text),
            Kind::Assistant {
                source_bytes,
                commentary,
            } => {
                let (source, notes) = text.split_at(source_bytes);
                let mut reply = if source.is_empty() {
                    String::new()
                } else if let Some(columns) = columns {
                    let mut body = super::markdown::render(source, columns, color);
                    if commentary && body.starts_with("  ") {
                        body.replace_range(..1, &paint("•", "90", color));
                    }
                    body
                } else {
                    super::display_text(&self::block(" ", source))
                };
                if !notes.is_empty() {
                    reply.push_str(&reply_notes(notes, columns));
                }
                reply
            }
        };
        format!("{}{rendered}", if separate { "\n" } else { "" })
    }
}

fn reply_notes(notes: &str, columns: Option<usize>) -> String {
    let Some(columns) = columns else {
        return super::display_text(notes);
    };
    let budget = columns.saturating_sub(3);
    let full = super::replay::TRUNCATED;
    let short = "[terminal preview truncated]";
    if full.len() > budget && notes.contains(full) {
        let label = if short.len() <= budget {
            short
        } else {
            "[truncated]"
        };
        return wrap_gutter(&notes.replacen(full, label, 1), columns);
    }
    wrap_gutter(notes, columns)
}

fn banner(text: &str, columns: Option<usize>, color: bool) -> String {
    // The session ID and shortcut guide follow the workspace, however
    // many rows the model name and directory need.
    let dim_from = text.lines().count().saturating_sub(2);
    let mut rows = Vec::new();
    for (index, field) in text.lines().enumerate() {
        let wrapped = columns.map(|width| wrap_gutter(field, width));
        for row in wrapped.as_deref().unwrap_or(field).lines() {
            rows.push(match index {
                0 => paint(row, "1;36", color),
                i if i >= dim_from => paint(row, "2", color),
                _ => super::display_text(row),
            });
        }
    }
    rows.join("\n")
}

// Keep approvals and questions literal, even when they include Markdown.
// In /status the first column names a field or introduces a group of rows.
fn report(text: &str, columns: Option<usize>, color: bool, kind: Kind) -> String {
    let accent = if kind == Kind::Attention {
        "1;33"
    } else {
        "1;36"
    };
    let width = columns.map_or(usize::MAX, |w| w.saturating_sub(3));
    let mut rows = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let plain = super::display_text(line).replace('\t', "    ");
        // Give a copyable status value the full row before breaking it.
        let plain = if kind == Kind::Report && plain.width() > width {
            plain.strip_prefix("  ").unwrap_or(&plain)
        } else {
            &plain
        };
        let label = if let Some((label, _)) = plain.split_once("  ") {
            label.len()
        } else if rows.is_empty() || lines.peek().is_some_and(|next| next.starts_with("  ")) {
            plain.len()
        } else {
            0
        };
        for range in wrap(plain, width) {
            let cut = label.clamp(range.start, range.end);
            let title = &plain[range.start..cut];
            let title = paint(title, accent, color && !title.is_empty());
            rows.push(format!("  {title}{}", &plain[cut..range.end]));
        }
    }
    rows.join("\n")
}

// keep offsets into the unstyled text so a style change never breaks a word.
// consume at least one grapheme even if the pane is narrower than it.
pub(super) fn wrap(text: &str, width: usize) -> Vec<std::ops::Range<usize>> {
    wrap_line(text, width, Wrap::Words)
}

/// Match the cell counts used when breaking a row into graphemes.
pub(super) fn cells(text: &str) -> usize {
    if classic_xterm() && !text.is_ascii() {
        text.graphemes(true).map(xterm_cells).sum()
    } else {
        text.width()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wrap {
    Words,
    Literal,
    Log,
}

pub(super) fn wrap_line(text: &str, width: usize, mode: Wrap) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut cells = 0;
        let mut space = None;
        let mut slash = None;
        let mut content = false;
        let mut end = text.len();
        for (offset, g) in text[start..].grapheme_indices(true) {
            if mode == Wrap::Words && g == " " && content {
                space = Some(start + offset);
            }
            content |= g != " ";
            cells += if classic_xterm() {
                xterm_cells(g)
            } else {
                g.width()
            };
            if cells > width && offset > 0 {
                end = space.or(slash).unwrap_or(start + offset);
                break;
            }
            if cells >= width.div_ceil(2) {
                // keep long path components together. log rows can also
                // break after a nearby space, retaining the separator.
                if mode != Wrap::Literal && g == "/" {
                    slash = Some(start + offset + 1);
                } else if mode == Wrap::Log && g == " " && content {
                    space = Some(start + offset + 1);
                }
            }
        }
        rows.push(start..end);
        start = end + usize::from(mode == Wrap::Words && space == Some(end));
    }
    if rows.is_empty() {
        rows.push(0..0);
    }
    rows
}

fn wrap_gutter(text: &str, columns: usize) -> String {
    let plain = super::display_text(text).replace('\t', "    ");
    let mut rows = Vec::new();
    for line in plain.split('\n') {
        let (prefix, body) = line.split_at_checked(2).unwrap_or(("", line));
        for (i, range) in wrap(body, columns.saturating_sub(3))
            .into_iter()
            .enumerate()
        {
            let gutter = if i == 0 { prefix } else { "  " };
            rows.push(format!("{gutter}{}", &body[range]));
        }
    }
    rows.join("\n")
}

pub(super) fn diff_style(line: &str) -> &'static str {
    match line.as_bytes().first() {
        Some(b'+') => "32",
        Some(b'-') => "31",
        Some(b'@') if line.starts_with("@@") => "36",
        _ => "",
    }
}

pub(super) fn colors(tty: bool, no_color: bool, term: Option<&str>) -> bool {
    tty && !no_color && term != Some("dumb")
}

pub(super) fn paint(text: &str, code: &str, enabled: bool) -> String {
    let plain = super::display_text(text);
    if enabled {
        format!("\x1b[{code}m{plain}\x1b[0m")
    } else {
        plain
    }
}

// Only renderer-owned margin tokens receive styling, never recorded escapes.
pub(super) fn styled(text: &str, enabled: bool) -> String {
    super::display_text(text)
        .split('\n')
        .map(|line| {
            let (prefix, code) = if line.starts_with("! ") {
                ("!", "33")
            } else if line.starts_with("> ") || line.starts_with("$ ") {
                (&line[..1], "36")
            } else if line.starts_with("  │") {
                ("  │", "90")
            } else if line.starts_with("  ┊") {
                ("  ┊", "90")
            } else if line.starts_with("· ") {
                ("·", "90")
            } else {
                ("", "90")
            };
            if prefix.is_empty() {
                line.to_owned()
            } else {
                format!("{}{}", paint(prefix, code, enabled), &line[prefix.len()..])
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn preview(text: &str, width: usize, lines: usize) -> String {
    bounded_preview(text, width, lines, text.len(), "… preview truncated")
}

pub(super) fn bounded_preview(
    text: &str,
    width: usize,
    lines: usize,
    bytes: usize,
    notice: &str,
) -> String {
    if width == 0 {
        return String::new();
    }
    let bounded = grapheme_prefix(text, bytes);
    let mut clipped = bounded.len() < text.len();
    let text = bounded;
    // only the shown lines and the one that marks the clip are laid out.
    let shown = text
        .match_indices('\n')
        .nth(lines)
        .map_or(text, |(end, _)| &text[..=end]);
    let plain = super::display_text(shown).replace('\t', "    ");
    let mut result = Vec::new();
    for line in plain.lines() {
        if result.len() == lines {
            clipped = true;
            break;
        }
        if let Some(prefix) = clipped_row(line, width) {
            let mut row = prefix.to_owned();
            row.push('…');
            result.push(row);
            clipped = true;
        } else {
            result.push(line.to_owned());
        }
    }
    if clipped {
        let notice = [notice, "… preview truncated", "… truncated", "…"]
            .into_iter()
            .find(|label| label.width() <= width)
            .expect("at least one cell");
        result.push(notice.into());
    }
    result.join("\n")
}

/// A byte-bounded prefix ending at a complete grapheme.
pub(super) fn grapheme_prefix(text: &str, bytes: usize) -> &str {
    let end = text.floor_char_boundary(bytes.min(text.len()));
    if let Some(next) = text[end..].chars().next() {
        // one scalar of lookahead distinguishes a complete last grapheme
        // from the start of one that continues beyond the decoded byte limit.
        let (safe, _) = text[..end + next.len_utf8()]
            .grapheme_indices(true)
            .next_back()
            .expect("the lookahead is nonempty");
        &text[..safe]
    } else {
        text
    }
}

// return a prefix with room for the ellipsis only when the line overflows.
pub(super) fn clipped_row(line: &str, width: usize) -> Option<&str> {
    let budget = width.saturating_sub(1);
    if line.is_ascii() {
        return (line.len() > width).then(|| &line[..budget]);
    }
    unicode_prefix(line, width, classic_xterm())
}

pub(super) fn classic_xterm() -> bool {
    static CLASSIC_XTERM: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let term = std::env::var("TERM").unwrap_or_default();
        (term == "xterm" || term.starts_with("xterm-"))
            && std::env::var("XTERM_VERSION").is_ok_and(|version| version.starts_with("XTerm("))
            && std::env::var_os("TMUX").is_none()
            && std::env::var_os("STY").is_none()
    });
    *CLASSIC_XTERM
}

fn modern_prefix(line: &str, width: usize) -> Option<&str> {
    let budget = width.saturating_sub(1);
    let mut cells = line.width();
    if cells <= width {
        return None;
    }
    let mut remaining = budget;
    let mut start = 0;
    loop {
        let rest = &line[start..];
        let mut estimated = 0;
        let mut graphemes = rest.grapheme_indices(true);
        let mut end = graphemes
            .find(|(_, g)| {
                estimated += g.width();
                estimated > remaining
            })
            .map_or(rest.len(), |(at, g)| at + g.len());
        // A ligature can contract across grapheme boundaries. Grow this
        // probe until its two sides have the width of the unbroken text.
        let used = loop {
            let used = rest[..end].width();
            if independent_at(rest, end, used, cells) {
                break used;
            }
            end = graphemes
                .find(|(_, g)| g.width() > 0)
                .map_or(rest.len(), |(at, g)| at + g.len());
        };
        if used > remaining {
            let prefix = &rest[..end];
            let mut cuts = prefix.grapheme_indices(true).rev().peekable();
            while let Some((mut at, grapheme)) = cuts.next() {
                // A run of standalone zero-cell marks adds no room. Its right
                // edge already failed; skip straight to the other edge.
                if grapheme.width() == 0 && prefix[..at].width() > remaining {
                    while let Some((earlier, _)) = cuts.next_if(|(_, g)| g.width() == 0) {
                        at = earlier;
                    }
                }
                let before = prefix[..at].width();
                if before <= remaining && independent_at(prefix, at, before, used) {
                    return Some(&line[..start + at]);
                }
            }
            return Some(&line[..start]);
        }
        start += end;
        cells -= used;
        remaining -= used;
    }
}

// A following grapheme may join the prefix before it joins a later one
// instead. Check both the immediate junction and the completed line.
fn independent_at(text: &str, at: usize, before: usize, total: usize) -> bool {
    let tail = &text[at..];
    if before + tail.width() != total {
        return false;
    }
    let Some((next, g)) = tail.grapheme_indices(true).find(|(_, g)| g.width() > 0) else {
        return true;
    };
    let end = next + g.len();
    before + tail[..end].width() == text[..at + end].width()
}

fn unicode_prefix(line: &str, width: usize, classic_xterm: bool) -> Option<&str> {
    let mut used = 0;
    let mut end = 0;
    for (at, grapheme) in line.grapheme_indices(true) {
        let cells = if classic_xterm {
            // classic XTerm may paint the individual pictographs in a joined emoji.
            xterm_cells(grapheme)
        } else if grapheme.is_ascii() {
            1
        } else if grapheme.width() == 2 && grapheme.chars().count() == 1 {
            // a standalone wide character, such as a CJK ideograph.
            2
        } else {
            return modern_prefix(line, width);
        };
        used += cells;
        if used > width {
            return Some(&line[..end]);
        }
        if used < width {
            end = at + grapheme.len();
        }
    }
    None
}

fn xterm_cells(grapheme: &str) -> usize {
    let mut chars = grapheme.chars();
    let first = chars.next().expect("a grapheme is nonempty");
    let cells = grapheme.width();
    if first.len_utf8() == grapheme.len() {
        if !first.is_ascii() && cells == 1 {
            // Classic XTerm can paint a bare pictograph (e.g. ✈) at its
            // emoji width. Probe that presentation without allocating.
            let mut bytes = [0; 7];
            let written = first.encode_utf8(&mut bytes).len();
            let selector = '\u{fe0f}'.encode_utf8(&mut bytes[written..]).len();
            return std::str::from_utf8(&bytes[..written + selector])
                .expect("two encoded scalars")
                .width()
                .max(cells);
        }
        return cells;
    }
    cells.max(first.width().unwrap_or(0) + chars.filter_map(UnicodeWidthChar::width).sum::<usize>())
}

pub(super) fn compact_shell_preview(
    value: &serde_json::Value,
    width: usize,
    lookup: Option<&str>,
) -> Option<String> {
    let (_, body) = shell_body(value)?;
    let notice = lookup.map(|id| format!("… /output {id}"));
    Some(bounded_preview(
        body,
        width.saturating_sub(5),
        4,
        4096,
        notice.as_deref().unwrap_or("… preview truncated; /output"),
    ))
}

pub(super) fn shell_body(value: &serde_json::Value) -> Option<(&str, &str)> {
    value["running"].as_bool()?;
    Some((value["id"].as_str()?, value["output"].as_str()?))
}

#[derive(Default)]
pub(super) struct ShellOutput {
    pending: std::collections::VecDeque<String>,
}
impl ShellOutput {
    // retain only pending shell provenance, not transcript or process history.
    pub(super) fn record(&mut self, call: &ToolCall) {
        self.pending.retain(|id| id != &call.id);
        if call.name == "shell" && !call.id.is_empty() && call.id.len() <= 1024 {
            if self.pending.len() == 1024 {
                self.pending.pop_front();
            }
            self.pending.push_back(call.id.clone());
        }
    }

    pub(super) fn render_outcome(
        &mut self,
        result: &super::compact::Outcome<'_>,
        width: usize,
    ) -> String {
        let (call_id, text, failed) = (result.id, result.text, result.failed);
        let shell = self
            .pending
            .iter()
            .position(|id| id == call_id)
            .and_then(|index| self.pending.remove(index))
            .is_some();
        if shell
            && let Some(value) = result.shell_value()
            && let Some((id, body)) = shell_body(value)
        {
            let exit = value["exit_code"].as_i64();
            let error = value["error"].as_str().unwrap_or_default();
            let failed = failed || exit.is_some_and(|code| code != 0) || !error.is_empty();
            let content = if error.is_empty() {
                body.to_owned()
            } else if body.is_empty() {
                error.to_owned()
            } else {
                format!("{body}\n{error}")
            };
            let mut rendered = output_at(&content, failed, width);
            if !failed && exit == Some(0) && value["running"] == false && body.is_empty() {
                rendered.push_str("  │ exit 0");
            }
            if failed && let Some(exit) = exit {
                let _ = write!(rendered, "\n  │ exit {exit}");
            }
            if value["truncated"] == true {
                rendered.push_str("\n  │ … output truncated");
            }
            if !rendered.is_empty() {
                rendered = format!(
                    "· shell {}\n{rendered}",
                    preview(id, width.saturating_sub(8), 1)
                );
            }
            return rendered;
        }
        output_at(text, failed, width)
    }
}

fn output_at(text: &str, failed: bool, width: usize) -> String {
    let text = preview(text, width.saturating_sub(4), 15);
    if text.is_empty() {
        return if failed {
            "! failed".into()
        } else {
            String::new()
        };
    }
    output(&text, failed)
}

pub(super) fn block(symbol: &str, text: &str) -> String {
    text.split('\n')
        .enumerate()
        .map(|(index, line)| format!("{} {line}", if index == 0 { symbol } else { " " }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Indents what a code-mode program's nested call printed under its program.
pub(super) fn nested(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    text.split('\n')
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn output(text: &str, failed: bool) -> String {
    let body = text
        .split('\n')
        .map(|line| format!("  │ {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    if failed {
        format!("! failed\n{body}")
    } else {
        body
    }
}

#[cfg(test)]
pub(super) fn action(call: &ToolCall) -> String {
    action_at(call, 80)
}

pub(super) fn action_at(call: &ToolCall, width: usize) -> String {
    let args = &call.arguments;
    if call.name == "shell" && args["action"] == "poll" {
        return String::new();
    }
    if call.name == "shell"
        && args["action"].as_str().unwrap_or("run") == "run"
        && let Some(command) = args["command"].as_str()
    {
        return block("$", &preview(command, width.saturating_sub(2), 4));
    }
    if call.name == ev_protocol::CODEMODE_TOOL
        && let Some(source) = args["source"].as_str()
    {
        return block("λ", &preview(source, width.saturating_sub(2), 6));
    }
    let detail = ["path", "query", "pattern", "url", "command", "id"]
        .iter()
        .find_map(|key| args[*key].as_str())
        .unwrap_or_default();
    let verb = args["action"].as_str().unwrap_or_default();
    block(
        "·",
        &format!(
            "{}{}{}{}{}",
            call.name,
            if verb.is_empty() { "" } else { " " },
            verb,
            if detail.is_empty() { "" } else { " · " },
            preview(detail, width.saturating_sub(20), 2)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    impl ShellOutput {
        fn render(&mut self, id: &str, text: &str, failed: bool, width: usize) -> String {
            self.render_outcome(
                &super::super::compact::Outcome {
                    id,
                    text,
                    failed,
                    ..Default::default()
                },
                width,
            )
        }
    }

    #[test]
    fn patch_colors_belong_to_the_diff_and_never_the_filename_or_shell() {
        let source = "Recorded net patch\n+file\n@@ -1 +1 @@\n-old\n+new\x1b[2J";
        let patch = Block::new(Kind::Patch, source.into());
        let color = Grouping::default().append(&patch, true);
        assert!(color.contains("\n  +file\n  \x1b[36m@@ -1 +1 @@\x1b[0m"));
        assert!(color.ends_with("\x1b[31m-old\x1b[0m\n  \x1b[32m+new\\u{1b}[2J\x1b[0m"));
        assert!(!Grouping::default().append(&patch, false).contains('\x1b'));
        assert_eq!(styled("+not a patch", true), "+not a patch");
    }

    #[test]
    fn approval_wraps_before_a_path_and_never_interprets_markup() {
        let block = Block::new(
            Kind::Attention,
            "edit requests approval: edit /home/ciro/**file**.txt\u{202e}".into(),
        );
        let plain = Grouping::default().append_at(&block, false, Some(35));
        assert_eq!(
            plain,
            "  edit requests approval: edit\n  /home/ciro/**file**.txt\\u{202e}"
        );
        let styled = Grouping::default().append_at(&block, true, Some(35));
        assert!(styled.starts_with("  \x1b[1;33medit requests approval: edit\x1b[0m\n"));
    }

    #[test]
    fn report_wraps_literal_help_and_escapes_status_fields() {
        let help = report(
            "/model [ID]\nShows the **current** model.",
            Some(22),
            false,
            Kind::Report,
        );
        assert_eq!(help, "  /model [ID]\n  Shows the\n  **current** model.");
        let status = report(
            "Access   ask\nPlace    a\x1b[2J",
            Some(40),
            true,
            Kind::Report,
        );
        assert!(status.contains("\x1b[1;36mAccess\x1b[0m   ask"));
        assert!(status.contains(r"a\u{1b}[2J"));
    }

    #[test]
    fn narrow_banner_keeps_the_whole_id_on_a_continuation_line() {
        let id = "0123456789abcdef0123456789abcdef";
        let block = Block::new(Kind::Banner, format!("  session: {id}"));
        let output = Grouping::default().append_at(&block, false, Some(42));
        assert_eq!(output, format!("  session:\n  {id}"));
    }

    #[test]
    fn long_paths_wrap_between_components_outside_code() {
        let path = "/home/ciro/projects/ev";
        let wrapped = wrap(path, 21);
        assert_eq!(&path[wrapped[0].clone()], "/home/ciro/projects/");
        assert_eq!(&path[wrapped[1].clone()], "ev");
        assert_eq!(wrap_line(path, 21, Wrap::Literal), [0..21, 21..22]);
        let path = "/home/界/long-name";
        for width in 5..24 {
            let rows = wrap(path, width);
            assert!(rows.iter().all(|r| path[r.clone()].width() <= width));
            assert_eq!(rows.into_iter().map(|r| &path[r]).collect::<String>(), path);
        }
    }

    #[test]
    fn a_wrapped_banner_does_not_dim_the_workspace() {
        let banner = Block::new(
            Kind::Banner,
            "  ev  ·  ask\n  model: terra\n  cwd: /my/long/directory\n  session: abc\n  /help"
                .into(),
        );
        let output = Grouping::default().append_at(&banner, true, Some(23));
        assert!(
            output.contains("\n  cwd:\n  /my/long/directory\n"),
            "{output}"
        );
        assert!(output.contains("\x1b[2m  session: abc\x1b[0m"));
    }

    #[test]
    fn reply_boundaries_preserve_complete_crlf_lines_and_escape_bare_returns() {
        for (source, expected) in [("done\r\n\r\n", "done"), ("done\r", "done\r")] {
            assert_eq!(assistant(source, false).1, expected);
        }
        let input = format!("{}\r\nlast\r\nmore", "x".repeat((16 << 10) - 6));
        assert!(assistant(&input, false).1.contains("\r\nlast\n"));
    }

    #[test]
    fn capped_replies_end_on_a_nearby_line_and_fit_the_notice() {
        let text = format!(
            "{}\n\n| Command | Result | Follow-up |\n{}",
            "ab\n".repeat(5454),
            "xy".repeat(100)
        );
        let (kind, source) = assistant(&text, false);
        let block = Block::new(kind, source);
        let output = Grouping::default().append_at(&block, false, Some(36));
        assert!(!output.contains("| Command"), "partial header");
        assert!(output.ends_with("\n  [terminal preview truncated]"));
        assert!(output.lines().all(|row| row.width() < 36));
        let wide = Grouping::default().append_at(&block, false, Some(100));
        assert!(wide.ends_with(super::super::replay::TRUNCATED));
        // A long line still gets a full preview. Do not drop a complete line
        // just because the next character is a line break.
        let (kind, _) = assistant(&"x".repeat(20 << 10), false);
        assert_eq!(
            kind,
            Kind::Assistant {
                source_bytes: 16 << 10,
                commentary: false
            }
        );
        let (_, end) = assistant(
            &format!("{}\nlast\nmore", "x".repeat((16 << 10) - 5)),
            false,
        );
        assert!(end.contains("\nlast\n"));
    }

    #[test]
    fn submissions_wrap_at_words_without_parsing_markdown() {
        let block = Block::new(
            Kind::Submission,
            "> **read** this file\n    界界界界界界".into(),
        );
        let mut grouping = Grouping::default();
        assert_eq!(
            grouping.append_at(&block, false, Some(14)),
            "> **read**\n  this file\n    界界界界\n  界界"
        );
        assert_eq!(Grouping::default().append(&block, false), block.text);
    }

    #[test]
    fn only_the_submission_marker_uses_color() {
        let text = format!(
            "\n  indented  \n> pasted\n│ output\n\t界e\u{301}👩‍💻ⵏ⵿ⴾ\n{}\n\nend\n",
            "x".repeat(16 << 10)
        );
        let text = block(">", text.trim_matches('\n'));
        let submission = Block::new(Kind::Submission, text.clone());
        let rendered = Grouping::default().append(&submission, true);
        assert!(rendered.starts_with("\x1b[1;36m>\x1b[0m   indented  \n"));
        assert_eq!(rendered, text.replacen('>', "\x1b[1;36m>\x1b[0m", 1));
        assert!(!rendered.contains("\x1b[K"));
        // no layout work: the same glyphs survive every terminal width.
        for enabled in [
            colors(false, false, Some("xterm")),
            colors(true, true, Some("xterm")),
            colors(true, false, Some("dumb")),
        ] {
            assert_eq!(Grouping::default().append(&submission, enabled), text);
        }
        assert_eq!(
            Grouping::default().append(&Block::new(Kind::User, "> fake prefix".into()), true),
            "> fake prefix"
        );
    }

    #[test]
    fn untrusted_controls_never_escape_typed_styles() {
        for kind in [
            Kind::Submission,
            Kind::User,
            Kind::Assistant {
                source_bytes: 3,
                commentary: false,
            },
            Kind::Context,
            Kind::Detail,
        ] {
            let rendered = Grouping::default().append(
                &Block::new(kind, "> a\x1b[0m\r\x1b]title\x07\nb".into()),
                true,
            );
            assert!(!rendered.contains("a\x1b[0m"));
            assert!(rendered.contains("a\\u{1b}[0m\\u{d}\\u{1b}]title\\u{7}"));
            assert!(!rendered.contains('\r'));
        }
    }

    #[test]
    fn capabilities_and_untrusted_ansi() {
        assert!(colors(true, false, Some("xterm")));
        assert!(!colors(false, false, Some("xterm")));
        assert!(!colors(true, true, Some("xterm")));
        assert!(!colors(true, false, Some("dumb")));
        assert_eq!(styled("$ hi\x1b[31m", false), "$ hi\\u{1b}[31m");
        assert_eq!(
            styled("$ hi\x1b[31m", true),
            "\x1b[36m$\x1b[0m hi\\u{1b}[31m"
        );
    }

    #[test]
    fn shell_envelopes_are_incremental_and_empty_polls_are_silent() {
        let mut shell = ShellOutput::default();
        let render = |shell: &mut ShellOutput, body: &str, running: bool, exit: Option<i64>| {
            shell.record(&ToolCall {
                id: "call".into(),
                name: "shell".into(),
                ..ToolCall::default()
            });
            shell.render(
                "call",
                &serde_json::json!({"id":"sh1", "running":running,
                "output":body, "exit_code":exit})
                .to_string(),
                false,
                80,
            )
        };
        assert_eq!(
            render(&mut shell, "first\n", true, None),
            "· shell sh1\n  │ first"
        );
        assert_eq!(render(&mut shell, "", true, None), "");
        assert_eq!(
            render(&mut shell, "", false, Some(0)),
            "· shell sh1\n  │ exit 0"
        );
        assert_eq!(
            render(&mut shell, "next\n", false, Some(0)),
            "· shell sh1\n  │ next"
        );
        assert_eq!(
            render(&mut shell, "", false, Some(2)),
            "· shell sh1\n! failed\n  │ exit 2"
        );
        assert_eq!(shell.render("unknown", "", true, 80), "! failed");
        let poll = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"action":"poll","id":"sh1"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&poll), "");
    }

    #[test]
    fn non_shell_json_collisions_preserve_content_and_failure() {
        let text = r#"{"id":"example","running":false,"output":"","important":"retain me"}"#;
        for name in ["read", "mcp_example"] {
            let mut shell = ShellOutput::default();
            shell.record(&ToolCall {
                id: "call".into(),
                name: name.into(),
                ..ToolCall::default()
            });
            assert_eq!(shell.render("call", text, false, 200), output(text, false));
            assert_eq!(shell.render("call", text, true, 200), output(text, true));
        }
    }

    #[test]
    fn interleaved_empty_result_does_not_hide_process_identity() {
        let mut shell = ShellOutput::default();
        for (call, process, body) in [
            ("run-a", "A", "first"),
            ("run-b", "B", ""),
            ("poll-a", "A", "next"),
        ] {
            let tool = ToolCall {
                id: call.into(),
                name: "shell".into(),
                arguments: if call == "poll-a" {
                    serde_json::json!({"action":"poll", "id":process})
                } else {
                    serde_json::json!({"action":"run", "command":process})
                },
            };
            shell.record(&tool);
            let _command = action(&tool);
            let text = serde_json::json!({"id":process,"running":true,"output":body}).to_string();
            let rendered = shell.render(call, &text, false, 80);
            if body.is_empty() {
                assert_eq!(rendered, "");
            } else {
                assert_eq!(rendered, format!("· shell {process}\n  │ {body}"));
            }
        }
    }

    #[test]
    fn provenance_is_bounded_consumed_and_rebuilt_on_replay() {
        let mut shell = ShellOutput::default();
        for index in 0..2048 {
            shell.record(&ToolCall {
                id: index.to_string(),
                name: "shell".into(),
                ..ToolCall::default()
            });
        }
        assert_eq!(shell.pending.len(), 1024);
        let text = r#"{"id":"A","running":true,"output":"hello"}"#;
        assert_eq!(shell.render("0", text, false, 200), output(text, false));
        assert!(
            shell
                .render("2047", text, false, 200)
                .starts_with("· shell A")
        );
        assert_eq!(shell.render("2047", text, false, 200), output(text, false));
        // reset/reconnect replay must reconstruct provenance from recorded calls.
        shell = ShellOutput::default();
        assert_eq!(shell.render("2047", text, false, 200), output(text, false));
        shell.record(&ToolCall {
            id: "2047".into(),
            name: "shell".into(),
            ..ToolCall::default()
        });
        assert!(
            shell
                .render("2047", text, false, 200)
                .starts_with("· shell A")
        );
        assert!(shell.pending.is_empty());
    }

    #[test]
    fn previews_bound_lines_and_display_width_after_sanitizing() {
        let text = preview(&"界\x1b[2Jabcdef\n".repeat(30), 12, 3);
        assert_eq!(text.lines().count(), 4);
        assert!(text.lines().take(3).all(|line| line.width() <= 12));
        assert!(!text.contains('\x1b'));
        assert!(text.ends_with("… truncated"));
    }

    #[test]
    fn a_direct_shell_preview_escapes_direction_controls_before_measuring() {
        let value =
            serde_json::json!({"id":"sh1", "running":false, "output":"a\u{202e}界\u{202c}b\nnext"});
        assert_eq!(
            compact_shell_preview(&value, 40, None).unwrap(),
            "a\\u{202e}界\\u{202c}b\nnext"
        );
        assert_eq!(
            compact_shell_preview(&value, 17, None).unwrap(),
            "a\\u{202e}界…\nnext\n… truncated"
        );
        assert_eq!(
            compact_shell_preview(&value, 16, None).unwrap(),
            "a\\u{202e}…\nnext\n… truncated"
        );
    }

    #[test]
    fn shell_truncation_names_output_only_when_its_existing_row_has_room() {
        let body = "a\nb\nc\nd\ne";
        let envelope = serde_json::json!({"id":"sh1", "running":false, "output":body});
        for (width, last) in [
            (80, "… preview truncated; /output"),
            (26, "… preview truncated"),
            (8, "…"),
        ] {
            let text = compact_shell_preview(&envelope, width, None).unwrap();
            assert_eq!(text.lines().last(), Some(last));
            assert_eq!(text.lines().count(), 5);
        }
        assert_eq!(
            preview(body, 80, 4).lines().last(),
            Some("… preview truncated")
        );
    }

    #[test]
    fn a_compact_shell_preview_bounds_even_zero_width_output() {
        let body = format!("a{}last", "\u{301}".repeat(3000));
        let value = serde_json::json!({"id":"sh1","running":false,"output":body});
        let preview = compact_shell_preview(&value, 40, None).unwrap();
        assert_eq!(preview, "… preview truncated; /output");
    }

    #[test]
    fn the_compact_byte_limit_keeps_only_complete_graphemes() {
        for (at_limit, after, expected) in [
            ("cafe", "\u{301}.rs", "caf"),
            ("flag-🇫", "🇷.svg", "flag-"),
            ("family-👨‍👩‍", "👧‍👦.svg", "family-"),
            ("worker-👩🏽‍💻", ".snap", "worker-👩🏽‍💻"),
            ("flags-🇫🇷", "🇬🇧.svg", "flags-🇫🇷"),
        ] {
            let first = "x".repeat(4096 - "\na\nb\n".len() - at_limit.len());
            let body = format!("{first}\na\nb\n{at_limit}{after}");
            let envelope = serde_json::json!({"id":"sh1","running":false,"output":body});
            let preview = compact_shell_preview(&envelope, 40, None).unwrap();
            assert_eq!(preview.lines().nth(3), Some(expected));
            assert!(preview.ends_with("… preview truncated; /output"));
        }
    }

    #[test]
    fn clipped_tool_output_preserves_whole_display_units() {
        for (line, width, expected) in [
            ("icons/👨‍👩‍👧‍👦.svg", 10, "icons/👨‍👩‍👧‍👦.…"),
            ("flag-🇫🇷.svg", 7, "flag-…"),
            ("assets/airports/✈️.svg", 18, "assets/airports/…"),
            ("cafe\u{301}.rs", 5, "cafe\u{301}…"),
            ("東京駅.rs", 6, "東京…"),
            ("fixtures/café.rs", 16, "fixtures/café.rs"),
            ("src/cli/terminal/feed.rs", 24, "src/cli/terminal/feed.rs"),
            ("one\ttwo", 10, "one    two"),
        ] {
            let result = output_at(line, false, width + 4);
            let expected = if classic_xterm() && line.starts_with("icons/") {
                "icons/…"
            } else {
                expected
            };
            assert_eq!(
                result.lines().next(),
                Some(format!("  │ {expected}").as_str())
            );
            assert!(expected.width() <= width);
        }
        assert_eq!(unicode_prefix("icons/👩🏽‍💻.svg", 9, false), Some("icons/👩🏽‍💻"));
        assert_eq!(unicode_prefix("icons/👩🏽‍💻.svg", 9, true), Some("icons/"));
        assert_eq!(
            unicode_prefix("assets/airports/✈.svg", 18, true),
            Some("assets/airports/")
        );
        assert_eq!(
            unicode_prefix("assets/airports/✈.svg", 18, false),
            Some("assets/airports/✈")
        );
        // match the composer's width for a ligature that spans graphemes.
        let ligature = "\u{2d4f}\u{2d7f}\u{2d3e}";
        assert_eq!(
            modern_prefix(&format!("a{ligature}xyz"), 3),
            Some(format!("a{ligature}").as_str())
        );
        assert_eq!(modern_prefix(&format!("a{ligature}xyz"), 5), None);
    }

    #[test]
    fn previews_clip_at_exact_cells_and_lines() {
        assert_eq!(preview("abcde", 5, 1), "abcde");
        assert_eq!(preview("abcdef", 5, 1), "abcd…\n…");
        assert_eq!(preview("ab界", 4, 1), "ab界");
        assert_eq!(preview("ab界x", 4, 1), "ab…\n…");
        assert_eq!(preview("a", 0, 1), "");
        assert_eq!(preview("ab", 1, 1), "…\n…");
        for (width, notice) in [
            (19, "… preview truncated"),
            (18, "… truncated"),
            (11, "… truncated"),
            (10, "…"),
            (1, "…"),
        ] {
            assert_eq!(preview("x\ny", width, 1).lines().last(), Some(notice));
        }
        assert_eq!(preview("a\nb\n", 4, 2), "a\nb");
        assert_eq!(preview("a\nb\n\n", 4, 2), "a\nb\n…");
    }

    #[test]
    fn multiline_prose_and_commands_share_a_content_edge() {
        assert_eq!(block(" ", "hello\nworld"), "  hello\n  world");
        let call = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"command":"echo hi\npwd","action":"run"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "$ echo hi\n  pwd");
    }
    #[test]
    fn output_has_a_thin_guide_and_only_failures_need_a_label() {
        assert_eq!(output("a\n\nb", false), "  │ a\n  │ \n  │ b");
        assert_eq!(output("oops", true), "! failed\n  │ oops");
    }
    #[test]
    fn programs_show_their_source_and_nested_calls_indent() {
        let call = ToolCall {
            name: "codemode".into(),
            arguments: serde_json::json!({"source":"(let a 1\n  (+ a 1))"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "λ (let a 1\n    (+ a 1))");
        assert_eq!(
            nested("· read_file · x\n  │ ok"),
            "  · read_file · x\n    │ ok"
        );
        assert_eq!(nested(""), "");
    }
    #[test]
    fn actions_are_readable_without_dumping_arguments() {
        let call = ToolCall {
            name: "read_file".into(),
            arguments: serde_json::json!({"path":"src/main.rs","line_count":200}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "· read_file · src/main.rs");
    }
}
