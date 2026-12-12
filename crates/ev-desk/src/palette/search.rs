//! Field-aware matching of the palette, ported from the old viewer's
//! `root/palette/search.rs` with its tests. Original text stays untouched;
//! only the visible rows pay for mapping lowercase match offsets back to
//! UTF-8 ranges.

use std::ops::Range;

pub(crate) fn fold(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        // even an ASCII session has middle dots in its context
        let mut folded = String::with_capacity(text.len());
        for ch in text.chars() {
            if ch.is_ascii() {
                folded.push(ch.to_ascii_lowercase());
            } else {
                folded.extend(ch.to_lowercase());
            }
        }
        folded
    }
}

#[derive(Debug)]
pub(crate) struct Query {
    pub text: String,
    tokens: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let tokens: Vec<_> = text.split_whitespace().map(fold).collect();
        Self {
            text: tokens.join(" "),
            tokens,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Rank {
    not_exact: bool,
    pub metadata: usize,
    worst: u8,
    total: u32,
    gaps: usize,
    boundaries: usize,
    start: usize,
}

impl Rank {
    pub fn reason(self) -> &'static str {
        if !self.not_exact {
            "Exact name"
        } else if self.metadata > 0 {
            "Includes context match"
        } else if self.worst == 4 {
            "Name abbreviation"
        } else {
            "Name match"
        }
    }
}

/// Folded fields and the best position of each ASCII letter and digit.
/// A byte addresses the name followed by the metadata, with 255 reserved
/// for a miss. Index the name even when the metadata does not fit.
#[derive(Clone, Debug)]
pub(super) struct Fields {
    name: Box<str>,
    metadata: Box<str>,
    positions: [u8; 36],
}

const MAX_LEN: usize = u8::MAX as usize;
const ABSENT: u8 = u8::MAX;

fn letter(byte: u8) -> Option<usize> {
    match byte {
        b'a'..=b'z' => Some(usize::from(byte - b'a')),
        b'0'..=b'9' => Some(26 + usize::from(byte - b'0')),
        _ => None,
    }
}

impl Fields {
    pub fn new(name: &str, metadata: &str) -> Self {
        let name = fold(name).into_boxed_str();
        let metadata = fold(metadata).into_boxed_str();
        let mut positions = [ABSENT; 36];
        let mut seen = 0u64;
        for (base, field) in [(0, &name), (name.len(), &metadata)] {
            if base + field.len() > MAX_LEN {
                break;
            }
            // a name hit beats every metadata hit. within a field
            // the first word start beats any earlier inner match.
            let mut fixed = seen;
            for (at, byte) in field.bytes().enumerate() {
                let Some(slot) = letter(byte) else { continue };
                let bit = 1u64 << slot;
                if fixed & bit != 0 {
                    continue;
                }
                if boundary(field, at) {
                    fixed |= bit;
                } else if seen & bit != 0 {
                    continue;
                }
                positions[slot] = u8::try_from(base + at).expect("short field");
                seen |= bit;
            }
        }
        Self {
            name,
            metadata,
            positions,
        }
    }

    fn find(&self, token: &str) -> Option<(bool, Match)> {
        if let &[byte] = token.as_bytes()
            && let Some(slot) = letter(byte)
            && self.name.len() <= MAX_LEN
        {
            let position = self.positions[slot];
            if position == ABSENT {
                if self.name.len() + self.metadata.len() > MAX_LEN {
                    return score(&self.metadata, token).map(|found| (true, found));
                }
                return None;
            }
            let at = usize::from(position);
            let metadata = at >= self.name.len();
            let (field, start) = if metadata {
                (&self.metadata, at - self.name.len())
            } else {
                (&self.name, at)
            };
            let class = if start == 0 {
                u8::from(field.len() != 1)
            } else {
                2 + u8::from(!boundary(field, start))
            };
            return Some((
                metadata,
                Match {
                    class,
                    start,
                    end: start + 1,
                    gaps: 0,
                    boundaries: 0,
                },
            ));
        }
        score(&self.name, token)
            .map(|found| (false, found))
            .or_else(|| score(&self.metadata, token).map(|found| (true, found)))
    }

    pub fn rank(&self, query: &Query) -> Option<Rank> {
        let mut rank = Rank {
            not_exact: self.name.as_ref() != query.text,
            ..Rank::default()
        };
        for token in &query.tokens {
            let (metadata, matched) = self.find(token)?;
            rank.metadata += usize::from(metadata);
            rank.worst = rank.worst.max(matched.class);
            rank.total += u32::from(matched.class);
            rank.gaps += matched.gaps;
            rank.boundaries += matched.boundaries;
            rank.start += matched.start;
        }
        Some(rank)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Match {
    class: u8,
    gaps: usize,
    boundaries: usize,
    start: usize,
    end: usize,
}

fn boundary(key: &str, at: usize) -> bool {
    at == 0
        || key[..at]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_alphanumeric())
}

fn score(key: &str, query: &str) -> Option<Match> {
    let contiguous = |class, start| Match {
        class,
        gaps: 0,
        boundaries: 0,
        start,
        end: start + query.len(),
    };
    if key == query {
        return Some(contiguous(0, 0));
    }
    if key.starts_with(query) {
        return Some(contiguous(1, 0));
    }
    // a single ASCII byte cannot overlap itself or span gaps. only
    // inspect word boundaries where the byte actually occurs.
    if let &[byte] = query.as_bytes() {
        let mut hits = key.match_indices(char::from(byte));
        let (first, _) = hits.next()?;
        if boundary(key, first) {
            return Some(contiguous(2, first));
        }
        return Some(match hits.find(|&(at, _)| boundary(key, at)) {
            Some((at, _)) => contiguous(2, at),
            None => contiguous(3, first),
        });
    }
    if let Some(first) = key.find(query) {
        if boundary(key, first) {
            return Some(contiguous(2, first));
        }
        // test boundaries before comparing the needle: repeated overlapping
        // non-boundary occurrences must not rescan a long query each time.
        if let Some(at) = key[first..]
            .char_indices()
            .skip(1)
            .map(|(at, _)| first + at)
            .find(|&at| boundary(key, at) && key[at..].starts_with(query))
        {
            return Some(contiguous(2, at));
        }
        return Some(contiguous(3, first));
    }
    // one greedy pass, with no alignment enumeration or per-candidate allocation.
    let mut chars = key.char_indices().enumerate();
    let mut start = None;
    let mut previous = 0;
    let mut gaps = 0;
    let mut boundaries = 0;
    let mut end = 0;
    for wanted in query.chars() {
        let (position, (at, c)) = chars.find(|(_, (_, c))| *c == wanted)?;
        if start.is_some() {
            gaps += position - previous - 1;
        } else {
            start = Some(at);
        }
        boundaries += usize::from(!boundary(key, at));
        previous = position;
        end = at + c.len_utf8();
    }
    Some(Match {
        class: 4,
        gaps,
        boundaries,
        start: start.unwrap_or(0),
        end,
    })
}

/// Match ranges always address the original string, even for expanding lowercase
/// characters such as İ. Merge overlapping token ranges for `StyledText`.
#[cfg(test)]
pub(crate) fn highlights(text: &str, query: &Query) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    highlights_into(text, query, &mut ranges, &mut Scratch::default());
    ranges
}

impl Scratch {
    pub(crate) const fn new() -> Self {
        Self {
            text: String::new(),
            mapping: Vec::new(),
        }
    }
}

/// What [`highlights_into`] works in: kept between calls, it grows once.
#[derive(Default)]
pub(crate) struct Scratch {
    /// The lowercase text.
    text: String,
    /// Where each character of it came from, for text that is not ASCII.
    mapping: Vec<(Range<usize>, Range<usize>)>,
}

/// [`highlights`] into `ranges`, which it empties first, in `scratch`: a
/// caller that keeps both allocates nothing once they have grown.
pub(crate) fn highlights_into(
    text: &str,
    query: &Query,
    ranges: &mut Vec<Range<usize>>,
    scratch: &mut Scratch,
) {
    ranges.clear();
    if query.tokens.is_empty() {
        return;
    }
    let ascii = text.is_ascii();
    let Scratch {
        text: normalized,
        mapping,
    } = scratch;
    normalized.clear();
    mapping.clear();
    if ascii {
        normalized.push_str(text);
        normalized.make_ascii_lowercase();
    } else {
        for (at, c) in text.char_indices() {
            for lower in c.to_lowercase() {
                let start = normalized.len();
                normalized.push(lower);
                mapping.push((start..normalized.len(), at..at + c.len_utf8()));
            }
        }
    }
    let normalized: &str = normalized;
    // a range of the normalized text as a range of the original
    let original = |start: usize, end: usize| {
        if ascii {
            start..end
        } else {
            let first = mapping
                .binary_search_by_key(&start, |(r, _)| r.start)
                .expect("a match starts at a normalized character");
            let last = mapping.partition_point(|(r, _)| r.start < end);
            mapping[first].1.start..mapping[last - 1].1.end
        }
    };
    for token in &query.tokens {
        let Some(found) = score(normalized, token) else {
            continue;
        };
        if found.class != 4 {
            ranges.push(original(found.start, found.end));
            continue;
        }
        // a subsequence: its runs of two characters or more are marked,
        // and a lone letter only where it starts a word (the initials of
        // an abbreviation); single scattered letters are noise
        let starts_word = |at: usize| {
            normalized[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric())
        };
        let mut wanted = token.chars();
        let mut next = wanted.next();
        let mut run: Option<(usize, usize, usize)> = None;
        for (at, c) in normalized[found.start..found.end].char_indices() {
            if next != Some(c) {
                continue;
            }
            let at = at + found.start;
            let end = at + c.len_utf8();
            run = match run {
                Some((start, last, n)) if last == at => Some((start, end, n + 1)),
                Some((start, last, n)) => {
                    if n >= 2 || starts_word(start) {
                        ranges.push(original(start, last));
                    }
                    Some((at, end, 1))
                }
                None => Some((at, end, 1)),
            };
            next = wanted.next();
        }
        if let Some((start, end, n)) = run
            && (n >= 2 || starts_word(start))
        {
            ranges.push(original(start, end));
        }
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    ranges.dedup_by(|next, previous| {
        if previous.end >= next.start {
            previous.end = previous.end.max(next.end);
            true
        } else {
            false
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(query: &str, rows: &[(&str, &str)]) -> Vec<usize> {
        let query = Query::new(query);
        let mut matches: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, (name, detail))| {
                Fields::new(name, detail).rank(&query).map(|r| (r, i))
            })
            .collect();
        matches.sort();
        matches.into_iter().map(|(_, i)| i).collect()
    }

    #[test]
    fn mixed_fields_keep_per_character_lowercase_and_expansions() {
        // sigma here must fold the same way as a single highlighted glyph
        assert_eq!(fold("APP · ΟΣ · İTeM\n/Æ"), "app · οσ · i\u{307}tem\n/æ");
    }

    #[test]
    fn golden_exact_names_and_fields() {
        assert_eq!(
            ranked(
                "main.rs",
                &[("main.rs.bak", ""), ("main.rs", "src/main.rs")]
            ),
            [1, 0]
        );
        assert_eq!(
            ranked("changes", &[("Other", "changes"), ("Toggle Changes", "")]),
            [1, 0]
        );
        assert_eq!(ranked("src/main", &[("main.rs", "src/main.rs")]), [0]);
    }

    #[test]
    fn later_word_start_beats_an_earlier_inner_match() {
        assert_eq!(score("foobar bar", "bar").unwrap().class, 2);
        assert_eq!(score("a---b", "--").unwrap().class, 2);
        assert_eq!(score("a---b", "--").unwrap().start, 2);
        assert_eq!(ranked("bar", &[("foobar bar", ""), ("foobar", "")]), [0, 1]);
    }

    #[test]
    fn single_ascii_byte_prefers_the_first_boundary_in_utf8() {
        assert_eq!(score("1", "1").unwrap().class, 0);
        assert_eq!(score("12", "1").unwrap().class, 1);
        let found = score("é1x1·1 1", "1").unwrap();
        assert_eq!((found.class, found.start, found.end), (2, 7, 8));
        let found = score("é1x1", "1").unwrap();
        assert_eq!((found.class, found.start, found.end), (3, 2, 3));
        assert_eq!(score("资料", "1"), None);
    }

    #[test]
    fn indexed_positions_agree_with_name_then_metadata_matching() {
        let check = |name: &str, metadata: &str| {
            let fields = Fields::new(name, metadata);
            for byte in (b'a'..=b'z').chain(b'0'..=b'9') {
                let token = char::from(byte).to_string();
                let expected = score(&fields.name, &token)
                    .map(|hit| (false, hit))
                    .or_else(|| score(&fields.metadata, &token).map(|hit| (true, hit)));
                assert_eq!(fields.find(&token), expected, "{token} {fields:?}");
            }
        };
        check("A", "abc");
        check("", "A");
        check("aZ", "z");
        check("9a1x1·1", "1 0 2");
        check("", "9");
        check("İtem·aBC éz_z z", "item a");
        check("資料", "xyz-y z");
        for len in [MAX_LEN - 1, MAX_LEN, MAX_LEN + 1, 32_768] {
            let tail = format!("{}z", "a".repeat(len - 1));
            check(&tail, "");
            check("", &tail);
            check("x", &tail);
        }
    }

    #[test]
    fn the_index_keeps_short_names_when_context_overflows() {
        let last = format!("{} z", "a".repeat(248));
        let fields = Fields::new("title", &last);
        assert_eq!(fields.positions[letter(b'z').unwrap()], 254);
        assert_eq!(fields.find("z"), Some((true, score(&last, "z").unwrap())));

        let longer = format!("{last}x");
        let fields = Fields::new("title", &longer);
        assert_eq!(fields.positions[letter(b't').unwrap()], 0);
        assert_eq!(fields.find("x"), Some((true, score(&longer, "x").unwrap())));
        assert_eq!(fields.find("q"), None);
    }

    #[test]
    fn compact_abbreviations_and_boundaries_break_ties() {
        assert_eq!(
            ranked("abc", &[("a.....b.....c", ""), ("a-b-c", "")]),
            [1, 0]
        );
        assert_eq!(ranked("tc", &[("t_xc", ""), ("t_x_c", "")]), [0, 1]);
        assert_eq!(ranked("tc", &[("t_xxc", ""), ("t_x_c", "")]), [1, 0]);
    }

    #[test]
    fn tokens_can_be_reordered_and_match_different_fields() {
        let rows = [("Fix Palette", "ev on mac"), ("Palette", "linux")];
        assert_eq!(ranked("mac palette", &rows), [0]);
        assert_eq!(ranked("palette mac", &rows), [0]);
        assert_eq!(ranked("palette windows", &rows), Vec::<usize>::new());
        assert_eq!(ranked("  FIX\tPALETTE ", &rows), [0]);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn highlights_use_original_utf8_ranges_and_merge_tokens() {
        assert_eq!(highlights("資料/ÉTAT.rs", &Query::new("état")), [7..12]);
        assert_eq!(highlights("İtem", &Query::new("i")), [0..2]);
        assert_eq!(highlights("İtem", &Query::new("\u{307}")), [0..2]);
        assert_eq!(highlights("foobar bar", &Query::new("bar")), [7..10]);
        assert_eq!(
            highlights("Toggle Changes", &Query::new("tc")),
            [0..1, 7..8]
        );
        assert_eq!(highlights("palette", &Query::new("pal palette")), [0..7]);
        assert_eq!(ranked("ÉTAT", &[("État", "")]), [0]);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn a_subsequence_marks_runs_and_initials_not_scattered_letters() {
        // "op" is a run, "f" starts a word, "l" is a lone letter inside one
        assert_eq!(highlights("Open File", &Query::new("opfl")), [0..2, 5..6]);
        assert_eq!(highlights("palette", &Query::new("plt")), [0..1]);
    }

    #[test]
    fn repeated_characters_and_long_metadata_are_bounded() {
        let long = "a".repeat(32_768);
        assert!(score(&long, "aaaab").is_none());
        assert!(score(&long, "a_a").is_none());
        assert!(score(&long, "aaaa").is_some());
    }

    #[test]
    fn abbreviation_alignment_is_greedy_and_bounded() {
        assert_eq!(
            ranked("abc", &[("a.....a_b_c", ""), ("a__b__c", "")]),
            [1, 0]
        );
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn highlight_fast_paths_keep_overlapping_tokens_and_utf8_spans() {
        assert_eq!(
            highlights("Toggle Changes", &Query::new("")),
            Vec::<Range<usize>>::new()
        );
        assert_eq!(
            highlights("資料/İtem", &Query::new(" \t ")),
            Vec::<Range<usize>>::new()
        );
        assert_eq!(
            highlights("PREFIX needle", &Query::new("prefix needle")),
            [0..6, 7..13]
        );
        assert_eq!(highlights("a---b", &Query::new("--")), [2..4]);
        assert_eq!(highlights("A_B_C", &Query::new("abc")), [0..1, 2..3, 4..5]);
        assert_eq!(highlights("資料/İtem", &Query::new("item")), [7..12]);
        assert_eq!(highlights("資料/İtem", &Query::new("i\u{307}tem")), [7..12]);
        assert_eq!(highlights("État", &Query::new("ét état")), [0..5]);
    }

    #[test]
    fn long_overlapping_inner_matches_do_not_search_every_suffix() {
        let key = format!("x{}", "a".repeat(32_768));
        let query = "a".repeat(16_384);
        let found = score(&key, &query).unwrap();
        assert_eq!(found.class, 3);
        assert_eq!(found.start, 1);
    }
}
