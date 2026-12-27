//! Field-aware matching of the palette, ported from the old viewer's
//! `root/palette/search.rs` with its tests. Original text stays untouched;
//! only the visible rows pay for mapping lowercase match offsets back to
//! UTF-8 ranges.

use std::cell::OnceCell;
use std::ops::Range;

use memchr::memmem::{self, Finder};

const PREPARED_TERMS: usize = 4;
const INLINE_PREFIX_BYTES: usize = 8;

fn fold_into(text: &str, folded: &mut String) {
    // context joins ASCII labels with uncased middle dots.
    if text.is_ascii() || text.split('·').all(str::is_ascii) {
        let start = folded.len();
        folded.push_str(text);
        folded[start..].make_ascii_lowercase();
    } else {
        for ch in text.chars() {
            if ch.is_ascii() {
                folded.push(ch.to_ascii_lowercase());
            } else {
                folded.extend(ch.to_lowercase());
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Query {
    text: String,
    terms: Vec<Range<usize>>,
}

/// Borrow the folded terms for one ranking pass. A paste can have
/// arbitrarily many terms, so keep only a fixed number of searchers.
pub(super) struct Matcher<'q> {
    query: &'q Query,
    prepared: Option<[Term<'q>; PREPARED_TERMS]>,
}

struct Term<'q> {
    text: &'q str,
    finder: OnceCell<Finder<'q>>,
}

impl Query {
    pub fn new(raw: &str) -> Self {
        let mut text = String::with_capacity(raw.len());
        let mut terms = Vec::new();
        for term in raw.split_whitespace() {
            if !text.is_empty() {
                text.push(' ');
            }
            let start = text.len();
            fold_into(term, &mut text);
            terms.push(start..text.len());
        }
        Self { text, terms }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn terms(&self) -> impl Iterator<Item = &str> {
        self.terms.iter().map(|span| &self.text[span.clone()])
    }

    pub(super) fn matcher(&self, prepare: bool) -> Matcher<'_> {
        Matcher {
            query: self,
            prepared: prepare.then(|| {
                let mut terms = self.terms();
                std::array::from_fn(|_| Term {
                    text: terms.next().unwrap_or_default(),
                    finder: OnceCell::new(),
                })
            }),
        }
    }
}

impl<'q> Matcher<'q> {
    fn terms(&self) -> impl Iterator<Item = (&'q str, Option<&OnceCell<Finder<'q>>>)> {
        // the query owns the complete list, including duplicates. slice
        // terms outside the prepared prefix only if ranking reaches them.
        self.query.terms.iter().enumerate().map(|(i, span)| {
            match self.prepared.as_ref().and_then(|terms| terms.get(i)) {
                Some(term) => (term.text, Some(&term.finder)),
                None => (&self.query.text[span.clone()], None),
            }
        })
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
    /// A hint for grouping ties. Different ranks may share an offset.
    pub(super) fn start(self) -> usize {
        self.start
    }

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

/// Lowercase search fields.
#[derive(Clone, Debug)]
pub(super) struct Fields {
    // both fields share an allocation. lowercase can change the split point.
    folded: Box<str>,
    name_len: usize,
}

impl Fields {
    pub fn new(name: &str, metadata: &str) -> Self {
        let mut folded = String::with_capacity(name.len() + metadata.len());
        fold_into(name, &mut folded);
        let name_len = folded.len();
        // an expanding name can leave too little room for a long context.
        folded.reserve_exact(metadata.len());
        fold_into(metadata, &mut folded);
        Self {
            folded: folded.into_boxed_str(),
            name_len,
        }
    }

    fn find<'q>(
        &self,
        term: &'q str,
        finder: Option<&OnceCell<Finder<'q>>>,
    ) -> Option<(bool, Match)> {
        let (name, metadata) = self.folded.split_at(self.name_len);
        score(name, term, finder)
            .map(|found| (false, found))
            .or_else(|| score(metadata, term, finder).map(|found| (true, found)))
    }

    pub fn rank(&self, matcher: &Matcher<'_>) -> Option<Rank> {
        let query = matcher.query;
        let mut rank = Rank {
            not_exact: self.name_len != query.text.len() || !self.folded.starts_with(&query.text),
            ..Rank::default()
        };
        for (term, finder) in matcher.terms() {
            let (metadata, hit) = self.find(term, finder)?;
            rank.metadata += usize::from(metadata);
            rank.worst = rank.worst.max(hit.class);
            rank.total += u32::from(hit.class);
            rank.gaps += hit.gaps;
            rank.boundaries += hit.boundaries;
            rank.start += hit.start;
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

/// `key` starts with `prefix`. A rank asks this of every candidate, and a
/// typed term is a few bytes: those are compared here, without a call.
fn starts_with(key: &[u8], prefix: &[u8]) -> bool {
    if prefix.len() > INLINE_PREFIX_BYTES {
        return key.starts_with(prefix);
    }
    key.len() >= prefix.len() && key.iter().zip(prefix).all(|(a, b)| a == b)
}

fn score<'q>(key: &str, term: &'q str, finder: Option<&OnceCell<Finder<'q>>>) -> Option<Match> {
    // both strings are folded. even a subsequence needs all the bytes
    // of the term, so skip needle setup for an oversized paste.
    if term.len() > key.len() {
        return None;
    }
    let contiguous = |class, start| Match {
        class,
        gaps: 0,
        boundaries: 0,
        start,
        end: start + term.len(),
    };
    if starts_with(key.as_bytes(), term.as_bytes()) {
        return Some(contiguous(u8::from(key.len() != term.len()), 0));
    }
    // a single ASCII byte cannot overlap itself or span gaps. only
    // inspect word boundaries where the byte actually occurs.
    if let &[byte] = term.as_bytes() {
        let mut hits = memchr::memchr_iter(byte, key.as_bytes());
        let first = hits.next()?;
        if boundary(key, first) {
            return Some(contiguous(2, first));
        }
        return Some(match hits.find(|&at| boundary(key, at)) {
            Some(at) => contiguous(2, at),
            None => contiguous(3, first),
        });
    }
    // A UTF-8 substring always starts on a character boundary.
    let first = finder.map_or_else(
        || memmem::find(key.as_bytes(), term.as_bytes()),
        |slot| slot.get_or_init(|| Finder::new(term)).find(key.as_bytes()),
    );
    if let Some(first) = first {
        if boundary(key, first) {
            return Some(contiguous(2, first));
        }
        // test boundaries before comparing the needle: repeated overlapping
        // non-boundary occurrences must not rescan a long term each time.
        if let Some(at) = key[first..]
            .char_indices()
            .skip(1)
            .map(|(at, _)| first + at)
            .find(|&at| boundary(key, at) && key[at..].starts_with(term))
        {
            return Some(contiguous(2, at));
        }
        return Some(contiguous(3, first));
    }
    // one greedy pass, with no alignment enumeration or per-candidate allocation.
    let mut start = None;
    let mut gaps = 0;
    let mut boundaries = 0;
    let mut end = 0;
    for wanted in term.chars() {
        let rest = &key[end..];
        let offset = rest.find(wanted)?;
        let at = end + offset;
        if start.is_some() {
            gaps += rest[..offset].chars().count();
        } else {
            start = Some(at);
        }
        boundaries += usize::from(!boundary(key, at));
        end = at + wanted.len_utf8();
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
/// characters such as İ. Merge overlapping term ranges for `StyledText`.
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
    if query.terms.is_empty() {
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
    for term in query.terms() {
        let Some(found) = score(normalized, term, None) else {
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
        let mut wanted = term.chars();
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

    fn fold(text: &str) -> String {
        let mut folded = String::with_capacity(text.len());
        fold_into(text, &mut folded);
        folded
    }

    fn score(key: &str, term: &str) -> Option<Match> {
        super::score(key, term, None)
    }

    #[test]
    fn length_check_uses_folded_utf8_on_both_sides() {
        let fields = Fields::new("İ", "aÅbc");
        for term in ["i\u{307}", "åc"] {
            let query = Query::new(term);
            assert!(fields.rank(&query.matcher(true)).is_some());
        }
        let paste = Query::new(&"x".repeat(65_536));
        let matcher = paste.matcher(true);
        assert!(fields.rank(&matcher).is_none());
        assert!(matcher.prepared.unwrap()[0].finder.get().is_none());
        assert_eq!(highlights("xxx", &paste), Vec::<Range<usize>>::new());
    }

    #[test]
    fn matching_keeps_duplicate_terms_without_allocating() {
        use ev_gauge::alloc::{installed, thread_counts};
        assert!(installed());
        let fields = Fields::new("alpha", "beta");
        // "et" needs a substring finder. "b" takes the single-byte path.
        for (term, count) in [
            ("et ", 0),
            ("et ", 1),
            ("et ", 4),
            ("et ", 5),
            ("b ", 65_536),
        ] {
            let query = Query::new(&term.repeat(count));
            let before = thread_counts();
            let rank = fields.rank(&query.matcher(false)).unwrap();
            assert_eq!(thread_counts(), before);
            assert_eq!(rank.metadata, count);
            let before = thread_counts();
            let prepared = fields.rank(&query.matcher(true)).unwrap();
            assert_eq!(thread_counts(), before, "{count} terms");
            assert_eq!(prepared, rank);
        }
    }

    #[test]
    fn prepared_and_one_shot_searches_agree_on_folded_terms() {
        let long = "λ".repeat(33);
        let query = Query::new(&format!("  İ\t--  ÉTAT  abc\t-- İ {long} "));
        let key = format!("x---b abc état i\u{307} λ{long}");
        let fields = Fields::new(&key, "");
        assert_eq!(
            query.text(),
            format!("i\u{307} -- état abc -- i\u{307} {long}")
        );
        let matcher = query.matcher(true);
        for (i, (term, finder)) in matcher.terms().enumerate() {
            assert_eq!(finder.is_some(), i < PREPARED_TERMS);
            let hit = fields.find(term, finder).unwrap();
            assert_eq!(hit, (false, score(&key, term).unwrap()));
        }
        assert!(fields.rank(&matcher).is_some());
        let inline = query.matcher(false);
        assert!(inline.terms().all(|(_, finder)| finder.is_none()));
        assert_eq!(fields.rank(&matcher), fields.rank(&inline));
        assert_eq!(
            highlights("a---b abc", &Query::new("vv ww xx zz -- abc")),
            [2..4, 6..9]
        );
        let query = Query::new(&long);
        let matcher = query.matcher(true);
        assert!(fields.rank(&matcher).is_some());
        assert_eq!(
            matcher.prepared.unwrap()[0].finder.get().unwrap().needle(),
            long.as_bytes()
        );
    }

    #[test]
    fn a_start_is_the_standard_prefix_and_exact_means_the_whole_key() {
        // lengths on both sides of the eight bytes compared in place, and
        // characters that share leading bytes
        let mut texts = vec![String::new()];
        for piece in ["a", "ab", "é", "è", "λ", "\u{307}", "abcdefgh", "abcdefgi"] {
            for n in [1, 2, 4, 9] {
                texts.push(piece.repeat(n));
                texts.push(format!("{}b", piece.repeat(n)));
            }
        }
        for key in &texts {
            for term in &texts {
                let prefix = key.starts_with(term.as_str());
                assert_eq!(starts_with(key.as_bytes(), term.as_bytes()), prefix);
                let class = score(key, term).map(|found| found.class);
                assert_eq!(class == Some(0), key == term, "{key:?} {term:?}");
                assert_eq!(class == Some(1), prefix && key != term, "{key:?} {term:?}");
            }
        }
    }

    fn ranked(query: &str, rows: &[(&str, &str)]) -> Vec<usize> {
        let query = Query::new(query);
        let matcher = query.matcher(true);
        let mut ranked: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, (name, detail))| {
                Fields::new(name, detail).rank(&matcher).map(|r| (r, i))
            })
            .collect();
        ranked.sort();
        ranked.into_iter().map(|(_, i)| i).collect()
    }

    #[test]
    fn mixed_fields_keep_per_character_lowercase_and_expansions() {
        // sigma here must fold the same way as a single highlighted glyph
        assert_eq!(fold("APP · ΟΣ · İTeM\n/Æ"), "app · οσ · i\u{307}tem\n/æ");
    }

    #[test]
    fn the_split_follows_expanding_lowercase_without_joining_fields() {
        let fields = Fields::new("İ", "A");
        assert_eq!(
            fields.find("a", None),
            Some((true, score("a", "a").unwrap()))
        );
        assert_eq!(fields.find("i\u{307}a", None), None);
        assert_eq!(fields.find("ia", None), None);
        assert_eq!(
            fields
                .rank(&Query::new("İ").matcher(false))
                .unwrap()
                .reason(),
            "Exact name"
        );
        assert_eq!(fold("A · B·C · Z"), "a · b·c · z");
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
    fn single_letters_agree_with_name_then_metadata_matching() {
        let check = |name: &str, metadata: &str| {
            let fields = Fields::new(name, metadata);
            let (name, metadata) = (fold(name), fold(metadata));
            for byte in (b'a'..=b'z').chain(b'0'..=b'9') {
                let term = char::from(byte).to_string();
                let expected = score(&name, &term)
                    .map(|hit| (false, hit))
                    .or_else(|| score(&metadata, &term).map(|hit| (true, hit)));
                assert_eq!(fields.find(&term, None), expected, "{term} {fields:?}");
            }
        };
        check("A", "abc");
        check("", "A");
        check("aZ", "z");
        check("πz", "z é1·1µ2");
        check("9a1x1·1", "1 0 2");
        check("", "9");
        check("İtem·aBC éz_z z", "item a");
        check("資料", "xyz-y z");
        for len in [2, 256, 32_768] {
            let tail = format!("{}z", "a".repeat(len - 1));
            check(&tail, "");
            check("", &tail);
            check("x", &tail);
        }
    }

    #[test]
    fn long_context_preserves_name_hits() {
        let fields = Fields::new("title", &format!("{}·i x", "a".repeat(32_768)));
        // an inner name match takes priority even over a context word start.
        let (metadata, hit) = fields.find("i", None).unwrap();
        assert!(!metadata);
        assert_eq!((hit.class, hit.start), (3, 1));
        let (metadata, hit) = fields.find("x", None).unwrap();
        assert!(metadata);
        assert_eq!((hit.class, hit.start), (2, 32_772));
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
    fn terms_can_be_reordered_and_match_different_fields() {
        let rows = [("Fix Palette", "ev on mac"), ("Palette", "linux")];
        assert_eq!(ranked("mac palette", &rows), [0]);
        assert_eq!(ranked("palette mac", &rows), [0]);
        assert_eq!(ranked("palette windows", &rows), Vec::<usize>::new());
        assert_eq!(ranked("  FIX\tPALETTE ", &rows), [0]);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn highlights_use_original_utf8_ranges_and_merge_terms() {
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
    fn abbreviation_gaps_count_characters_while_the_range_counts_bytes() {
        let hit = score("λ·a.短b-éx", "abé").unwrap();
        assert_eq!(
            (hit.class, hit.gaps, hit.boundaries, hit.start, hit.end),
            (4, 3, 1, 4, 13)
        );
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
    fn highlight_fast_paths_keep_overlapping_terms_and_utf8_spans() {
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
