use crate::{Result, invalid};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

pub fn check_text(text: &str) -> Result<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(invalid("the fact's text is empty"));
    }
    let characters = text.chars().count();
    if characters > 300 {
        return Err(invalid(format!(
            "a fact has at most 300 characters after whitespace normalization; got {characters}; keep it to one or two sentences"
        )));
    }
    if let Some(reason) = secret(&text) {
        return Err(invalid(format!(
            "refused: {reason}; never store secrets, only where to find them"
        )));
    }
    Ok(text)
}
pub fn normalize_tags(tags: &[String]) -> Result<Vec<String>> {
    if tags.len() > 5 {
        return Err(invalid("a fact has at most 5 tags"));
    }
    let mut output = Vec::new();
    for tag in tags {
        let tag = tag.trim().to_lowercase();
        if tag.is_empty() || output.contains(&tag) {
            continue;
        }
        if tag.chars().count() > 32 || tag.chars().any(char::is_whitespace) {
            return Err(invalid("a tag is one word of at most 32 characters"));
        }
        if secret(&tag).is_some() {
            return Err(invalid("refused: a tag looks like a secret"));
        }
        output.push(tag);
    }
    Ok(output)
}

pub fn secret(text: &str) -> Option<&'static str> {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    static ASSIGNED: OnceLock<Regex> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"\b(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
            r"\b(glpat-[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,})",
            r"\b(sk-(ant-|proj-)?[A-Za-z0-9_-]{20,}|(sk|rk)_(live|test)_[A-Za-z0-9]{16,})",
            r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{16,}",
            r"\b(AKIA|ASIA)[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z_-]{35}\b",
            r"\bya29\.[0-9A-Za-z_-]{20,}",
            r"\b(npm_[A-Za-z0-9]{36}|hf_[A-Za-z0-9]{30,}|tskey-[A-Za-z0-9-]{20,})",
            r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            r"://[^/\s:@]+:[^/\s@]{3,}@",
        ]
        .into_iter()
        .map(|pattern| Regex::new(pattern).expect("constant credential regex"))
        .collect()
    });
    if patterns.iter().any(|pattern| pattern.is_match(text)) {
        return Some("it looks like a token, key, or password");
    }
    let assigned=ASSIGNED.get_or_init(||Regex::new(r#"(?i)(?:\b|_)(password|passwd|pwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|client[_-]?secret)["']?\s*[:=]\s*["']?([^\s"',;]{4,})"#).expect("constant assignment regex"));
    for captures in assigned.captures_iter(text) {
        let name = captures[1].to_lowercase();
        let value = &captures[2];
        let placeholder = value.starts_with(['$', '<', '{', '[', '%', '*', '('])
            || value.trim_matches(['*', 'x', 'X', '.']).is_empty()
            || value.starts_with("~/")
            || value.starts_with('/');
        if !placeholder
            && (["password", "passwd", "pwd"].contains(&name.as_str())
                || value.chars().any(|c| c.is_ascii_digit()))
        {
            return Some("it assigns a value to a secret's name");
        }
    }
    if text
        .split(|c: char| !c.is_ascii_alphanumeric() && !"+_-=".contains(c))
        .any(random_looking)
    {
        return Some("it holds a long random-looking string");
    }
    None
}
fn random_looking(word: &str) -> bool {
    if word.len() < 32
        || !word.chars().any(char::is_uppercase)
        || !word.chars().any(char::is_lowercase)
        || word.chars().filter(char::is_ascii_digit).count() < 2
    {
        return false;
    }
    let mut counts = HashMap::<char, f64>::new();
    for character in word.chars() {
        *counts.entry(character).or_default() += 1.;
    }
    let n = counts.values().sum::<f64>();
    counts
        .values()
        .map(|count| {
            let probability = *count / n;
            -probability * probability.log2()
        })
        .sum::<f64>()
        >= 4.0
}

pub fn words(text: &str) -> Vec<String> {
    static STOP: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let stop=STOP.get_or_init(||"the and for that this with from are was were has have had not but its into than then them they you your our out use used uses can could should would will when what which where who how all any each per via also only just more most some such very before after over under about make sure there here one two does did done been being let lets get got need needs like it's don't".split_whitespace().collect());
    let mut output = Vec::new();
    for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        if word.len() < 3 || word.len() > 48 {
            continue;
        }
        let mut word = word.to_lowercase();
        if word.len() > 4 && word.ends_with('s') && !word.ends_with("ss") {
            word.pop();
        }
        if word.len() >= 3 && !stop.contains(word.as_str()) && !output.contains(&word) {
            output.push(word);
        }
    }
    output
}
pub fn similar(a: &str, b: &str) -> bool {
    let a_words = words(a);
    let b_words = words(b);
    if a_words.is_empty() || b_words.is_empty() {
        return a.trim().to_lowercase() == b.trim().to_lowercase();
    }
    let shared = a_words.iter().filter(|word| b_words.contains(word)).count();
    shared * 10 >= (a_words.len() + b_words.len() - shared) * 6
}
