use std::ops::Range;
fn expand_tabs(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\t') {
        text.replace('\t', "    ").into()
    } else {
        text.into()
    }
}

/// A range on character boundaries in the expanded text, mapped back
/// to the original bytes. A partially covered tab belongs to the range.
fn raw_range(text: &str, mut range: Range<usize>) -> Range<usize> {
    for tab in memchr::memchr_iter(b'\t', text.as_bytes()) {
        // Earlier tabs have already been collapsed, so `tab` is now at
        // its original position. Later tabs are still four bytes wide.
        if range.end <= tab {
            break;
        }
        if range.start > tab {
            range.start = range.start.saturating_sub(3).max(tab);
        }
        range.end = range.end.saturating_sub(3).max(tab + 1);
    }
    range
}

/// The changed middle of two lines, as byte ranges of each, when they
/// share at least a quarter of their characters at the start and end.
fn changed(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let shared = old[..prefix].chars().count() + old[old.len() - suffix..].chars().count();
    let longest = old.chars().count().max(new.chars().count());
    if shared == 0 || shared * 4 < longest {
        return None;
    }
    Some((prefix..old.len() - suffix, prefix..new.len() - suffix))
}

/// The changed middle of a removed line and the added line that replaced
/// it, in bytes of each as written. None when they have little in common.
pub fn changed_words(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let (a, b) = changed(&expand_tabs(old), &expand_tabs(new))?;
    Some((raw_range(old, a), raw_range(new, b)))
}

fn raw_offset(text: &str, at: usize, up: bool) -> usize {
    let mut expanded = 0;
    for (byte, c) in text.char_indices() {
        let width = if c == '\t' { 4 } else { c.len_utf8() };
        if at < expanded + width {
            return if up && at > expanded {
                byte + c.len_utf8()
            } else {
                byte
            };
        }
        expanded += width;
    }
    text.len()
}

fn whole_words(
    old: &str,
    new: &str,
    a: Range<usize>,
    b: Range<usize>,
) -> (Range<usize>, Range<usize>) {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let opens = |text: &str, start| text[start..].chars().next().is_some_and(word);
    let closes = |text: &str, end| text[..end].chars().next_back().is_some_and(word);
    // the compared prefix and suffix can have different raw lengths
    // on each side: a tab compared equal to four spaces.
    let widen_start = opens(old, a.start) || opens(new, b.start);
    let widen_end = closes(old, a.end) || closes(new, b.end);
    let widen = |text: &str, mut range: Range<usize>| {
        if widen_start {
            range.start = text[..range.start].trim_end_matches(word).len();
        }
        if widen_end {
            range.end = text.len() - text[range.end..].trim_start_matches(word).len();
        }
        range
    };
    (widen(old, a), widen(new, b))
}


fn main(){
let alphabet=['a','_','-',' ','\t','é','界','\u{301}','🦀'];
let mut texts=vec![String::new()];
let mut prev=vec![String::new()];
for _ in 0..4 {let mut level=Vec::new(); for s in &prev {for c in alphabet{let mut t=s.clone();t.push(c);level.push(t);}}texts.extend(level.iter().cloned());prev=level;}
let mut ranges=0;
for text in &texts {
let expanded=expand_tabs(text);
let borders:Vec<_>=(0..=expanded.len()).filter(|&i|expanded.is_char_boundary(i)).collect();
for (i,&start) in borders.iter().enumerate(){for &end in &borders[i..]{
let expected=raw_offset(text,start,false)..raw_offset(text,end,true);
assert_eq!(raw_range(text,start..end),expected,"{text:?} {start}..{end}");
ranges+=1;
}}
}
let short=texts.iter().filter(|s|s.chars().count()<=3).collect::<Vec<_>>();
let mut pairs=0;let mut marked=0;
for a in &short{for b in &short{
pairs+=1;
if let Some((x,y))=changed_words(a,b){let (x,y)=whole_words(a,b,x,y);
assert!(a.get(x).is_some(),"old {a:?} new {b:?}");assert!(b.get(y).is_some(),"old {a:?} new {b:?}");
marked+=1;}
}}
println!("texts={} raw_ranges={} pairs={} marked_pairs={} all oracle checks pass",texts.len(),ranges,pairs,marked);
}
