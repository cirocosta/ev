//! Labels: Mermaid text broken into measured lines.
//!
//! Follows Pele's `src/text/label.ts` (MIT, see NOTICE): `<br>` and `\n`
//! break lines, entities decode, markup tags and Markdown emphasis drop
//! out, and long lines wrap at word boundaries.

use crate::scene::{Font, Measure};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Label {
    pub lines: Vec<String>,
    pub width: f64,
    pub height: f64,
    pub font: Option<Font>,
}

impl Label {
    fn line_height(&self) -> f64 {
        self.font.map_or(0., |f| f64::from(f.line_height()))
    }

    /// The middle of each line, for a label centered at `y`.
    pub fn line_centers(&self, y: f64) -> impl Iterator<Item = (f64, &str)> {
        let lh = self.line_height();
        let top = y - self.height / 2.;
        self.lines.iter().enumerate().map(move |(i, line)| {
            #[allow(clippy::cast_precision_loss)] // labels have few lines
            let i = i as f64;
            (top + lh * (i + 0.5), line.as_str())
        })
    }
}

/// Lays out Markdown `text`, whose `*` and `_` emphasis markers do not
/// show, as Pele reads labels that Mermaid treats as Markdown.
pub fn layout_markdown(text: &str, font: Font, measure: &dyn Measure, wrap: f64) -> Label {
    if text.contains(['*', '_']) {
        layout(&strip_emphasis(text), font, measure, wrap)
    } else {
        layout(text, font, measure, wrap)
    }
}

/// Removes Markdown emphasis markers by the rules of Pele's `label.ts`: a
/// marker opens before text and when it closes later, closes after text,
/// and an underscore inside a word is a letter.
fn strip_emphasis(text: &str) -> String {
    // a marker can only open if its last occurrence starts after it.
    let last_star = [text.rfind('*'), text.rfind("**")];
    let last_underscore = [text.rfind('_'), text.rfind("__")];
    let mut out = String::with_capacity(text.len());
    // which of single and double markers are open.
    let mut open = [false, false];
    let mut previous = ' ';
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let prev = std::mem::replace(&mut previous, ch);
        if ch == '*' || ch == '_' {
            let double = chars.peek().is_some_and(|&(_, next)| next == ch);
            let bit = usize::from(double);
            // each marker character is one byte.
            let end = at + 1 + bit;
            let next = text[end..].chars().next().unwrap_or(' ');
            let last = if ch == '*' {
                last_star
            } else {
                last_underscore
            };
            let can_open =
                !open[bit] && !next.is_whitespace() && last[bit].is_some_and(|pos| pos >= end);
            let can_close = open[bit] && !prev.is_whitespace();
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let wordy = ch == '_' && word(prev) && word(next);
            if (can_open || can_close) && !wordy {
                open[bit] = can_open;
                if double {
                    chars.next();
                }
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Lays out `text` in `font`, wrapping lines wider than `wrap`.
pub fn layout(text: &str, font: Font, measure: &dyn Measure, wrap: f64) -> Label {
    let text = clean(text);
    if text.trim().is_empty() {
        return Label::default();
    }
    let mut lines = Vec::new();
    for line in text.split('\n') {
        wrap_line(line.trim(), font, measure, wrap, &mut lines);
    }
    let width = lines
        .iter()
        .map(|l| f64::from(measure.width(l, font)))
        .fold(0., f64::max);
    #[allow(clippy::cast_precision_loss)] // labels have few lines
    let height = lines.len() as f64 * f64::from(font.line_height());
    Label {
        lines,
        width,
        height,
        font: Some(font),
    }
}

fn wrap_line(line: &str, font: Font, measure: &dyn Measure, wrap: f64, out: &mut Vec<String>) {
    let fits = |s: &str| f64::from(measure.width(s, font)) <= wrap;
    if fits(line) {
        out.push(line.to_string());
        return;
    }
    let mut current = String::new();
    for word in line.split_whitespace() {
        if current.is_empty() {
            current.push_str(word);
            continue;
        }
        let prev_len = current.len();
        current.push(' ');
        current.push_str(word);
        if !fits(&current) {
            out.push(current[..prev_len].to_owned());
            current.clear();
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

/// Turns Mermaid label text into plain lines joined by `\n`.
pub fn clean(text: &str) -> String {
    let text = text.trim();
    // a "`markdown string`" keeps its words and drops the backticks.
    let text = text
        .strip_prefix('`')
        .and_then(|t| t.strip_suffix('`'))
        .unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut may_have_tag = true;
    while let Some(c) = rest.chars().next() {
        if c == '<' && may_have_tag {
            if let Some(end) = rest.find('>') {
                let tag = rest[1..end].trim().trim_end_matches('/').trim();
                let name = tag
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if name.eq_ignore_ascii_case("br") {
                    out.push('\n');
                    rest = &rest[end + 1..];
                    continue;
                }
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    rest = &rest[end + 1..];
                    continue;
                }
            } else {
                // no later suffix can contain a closing bracket either.
                may_have_tag = false;
            }
        } else if rest.starts_with("\\n") {
            out.push('\n');
            rest = &rest[2..];
            continue;
        } else if c == '&' || c == '#' {
            if let Some((decoded, used)) = entity(rest) {
                out.push(decoded);
                rest = &rest[used..];
                continue;
            }
        } else if rest.starts_with("**") || rest.starts_with("__") {
            rest = &rest[2..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Decodes the entities in `text`, and nothing else.
pub(crate) fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if (c == '&' || c == '#')
            && let Some((decoded, used)) = entity(rest)
        {
            out.push(decoded);
            rest = &rest[used..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Decodes an HTML entity (`&amp;`) or Mermaid's form (`#quot;`, `#35;`)
/// at the start of `s`.
fn entity(s: &str) -> Option<(char, usize)> {
    // the semicolon must be at byte index 2 through 10.
    let end = s.bytes().take(11).position(|b| b == b';')?;
    if end < 2 {
        return None;
    }
    let body = &s[1..end];
    let decoded = if let Some(num) = body.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        char::from_u32(code)?
    } else if body.chars().all(|c| c.is_ascii_digit()) && s.starts_with('#') {
        char::from_u32(body.parse().ok()?)?
    } else {
        match body {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => ' ',
            "copy" => '\u{a9}',
            "rarr" => '\u{2192}',
            "larr" => '\u{2190}',
            "hellip" => '\u{2026}',
            "mdash" => '\u{2014}',
            "ndash" => '\u{2013}',
            _ => return None,
        }
    };
    Some((decoded, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{FixedWidth, Weight};

    const FONT: Font = Font::sans(10., Weight::Regular);

    #[test]
    fn breaks_lines_and_drops_markup() {
        assert_eq!(clean("a<br/>b<br>c\\nd"), "a\nb\nc\nd");
        assert_eq!(clean("<b>bold</b> and **strong**"), "bold and strong");
        assert_eq!(clean("#quot;x#quot; &amp; #35;"), "\"x\" & #");
        assert_eq!(clean("`a **b**`"), "a b");
        assert_eq!(clean("1 < 2"), "1 < 2");
    }

    #[test]
    fn keeps_unterminated_tags_without_skipping_other_markup() {
        assert_eq!(clean("<b>é</b><< &amp; <茶\\n**tea**"), "é<< & <茶\ntea");
    }

    #[test]
    fn decodes_entities_at_the_byte_limit() {
        let text = "é &#x001F600; &#x0001F600; &#é &amp;";
        assert_eq!(decode_entities(text), "é 😀 &#x0001F600; &#é &");
    }

    #[test]
    fn drops_emphasis_markers() {
        assert_eq!(strip_emphasis("This **is** _Markdown_"), "This is Markdown");
        assert_eq!(
            strip_emphasis("snake_case and a * b"),
            "snake_case and a * b"
        );
    }

    #[test]
    fn distinguishes_adjacent_and_unmatched_emphasis_markers() {
        assert_eq!(strip_emphasis("**é***茶*"), "é茶");
        assert_eq!(strip_emphasis("**é*"), "*é");
        assert_eq!(strip_emphasis("é_茶 _水_ *空"), "é_茶 水 *空");
    }

    #[test]
    fn lays_out_plain_and_emphasized_markdown_labels_the_same() {
        let measure = FixedWidth(1.);
        let plain = layout_markdown("café<br>tea", FONT, &measure, 100.);
        let emphasized = layout_markdown("_café_<br>**tea**", FONT, &measure, 100.);
        assert_eq!(plain.lines, ["café", "tea"]);
        assert_eq!(plain, emphasized);
    }

    #[test]
    fn wraps_multibyte_words_at_the_width_boundary() {
        let label = layout("aé 茶 水", FONT, &FixedWidth(1.), 30.);
        assert_eq!(label.lines, ["aé", "茶 水"]);
        assert!((label.width - 30.).abs() < 0.01);
    }

    #[test]
    fn wraps_long_lines_at_words() {
        let label = layout("one two three four", FONT, &FixedWidth(1.), 100.);
        assert_eq!(label.lines, ["one two", "three four"]);
        assert!((label.width - 100.).abs() < 0.01);
        assert!((label.height - 30.).abs() < 0.01);
    }
}
