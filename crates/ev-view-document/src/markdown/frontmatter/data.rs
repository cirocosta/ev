use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

const SOURCE_BYTES: usize = 8 * 1024;
const INPUT_BYTES: usize = 16 * 1024;
const MAX_NODES: usize = 128;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    pub source: String,
    pub fields: Result<Vec<(String, Value)>, String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Number(String),
    Bool(bool),
    Null,
    Sequence(Vec<Value>),
    Mapping(Vec<(String, Value)>),
}

/// A bounded block-style excerpt; indentation includes continuation lines.
pub(super) fn snippet(value: &Value, depth: usize, item: bool) -> String {
    let mut out = Snippet(String::new());
    if emit(value, depth, &mut out).is_err() {
        return "value too large; use Source".into();
    }
    if item {
        out.0.drain(..depth * 2);
    }
    out.0
}

struct Snippet(String);

impl fmt::Write for Snippet {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.0.len() + text.len() > SOURCE_BYTES {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

fn collection(value: &Value) -> bool {
    matches!(value, Value::Sequence(v) if !v.is_empty())
        || matches!(value, Value::Mapping(v) if !v.is_empty())
}

fn emit(value: &Value, depth: usize, out: &mut Snippet) -> fmt::Result {
    use fmt::Write as _;
    match value {
        Value::Sequence(values) if !values.is_empty() => {
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    out.write_char('\n')?;
                }
                write!(out, "{:width$}-", "", width = depth * 2)?;
                emit_child(value, depth, out)?;
            }
        }
        Value::Mapping(fields) if !fields.is_empty() => {
            for (i, (key, value)) in fields.iter().enumerate() {
                if i > 0 {
                    out.write_char('\n')?;
                }
                write!(out, "{:width$}", "", width = depth * 2)?;
                emit_string(key, out)?;
                out.write_char(':')?;
                emit_child(value, depth, out)?;
            }
        }
        _ => {
            write!(out, "{:width$}", "", width = depth * 2)?;
            emit_scalar(value, out)?;
        }
    }
    Ok(())
}

fn emit_child(value: &Value, depth: usize, out: &mut Snippet) -> fmt::Result {
    use fmt::Write as _;
    if collection(value) {
        out.write_char('\n')?;
        emit(value, depth + 1, out)
    } else {
        out.write_char(' ')?;
        emit_scalar(value, out)
    }
}

fn emit_scalar(value: &Value, out: &mut Snippet) -> fmt::Result {
    use fmt::Write as _;
    match value {
        Value::String(s) => emit_string(s, out),
        Value::Number(s) => out.write_str(s),
        Value::Bool(b) => write!(out, "{b}"),
        Value::Null => out.write_str("null"),
        Value::Sequence(_) => out.write_str("[]"),
        Value::Mapping(_) => out.write_str("{}"),
    }
}

fn emit_string(text: &str, out: &mut Snippet) -> fmt::Result {
    use fmt::Write as _;
    let quote = text.is_empty()
        || text.trim() != text
        || text.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || text.contains(": ")
        || text.contains(" #")
        || text.chars().any(char::is_control)
        || reads_as_scalar(text);
    if !quote {
        return out.write_str(text);
    }
    out.write_char('"')?;
    for ch in text.chars() {
        match ch {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            ch if ch.is_control() => write!(out, "\\u{:04x}", ch as u32)?,
            ch => out.write_char(ch)?,
        }
    }
    out.write_char('"')
}

/// Whether plain `text` could read back as a null, boolean, or number in
/// YAML 1.1 or 1.2; quoting keeps it a string.
fn reads_as_scalar(text: &str) -> bool {
    ["~", "null", "true", "false", "yes", "no", "on", "off"]
        .iter()
        .any(|word| text.eq_ignore_ascii_case(word))
        || text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '.'))
}

#[must_use]
pub fn parse(source: &str) -> Frontmatter {
    let mut end = source.len().min(SOURCE_BYTES);
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    Frontmatter {
        source: source[..end].to_owned(),
        fields: parse_fields(source),
        truncated: end < source.len(),
    }
}

fn parse_fields(source: &str) -> Result<Vec<(String, Value)>, String> {
    if source.len() > INPUT_BYTES {
        return Err("YAML exceeds 16 KiB; shorten the metadata.".into());
    }
    if source.lines().all(|line| {
        let line = line.trim();
        line.is_empty() || line.starts_with('#')
    }) {
        return Ok(Vec::new());
    }
    let options = serde_saphyr::options! {
        strict_booleans: true,
        reject_unsupported_tags: true,
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
        non_finite_float_policy: serde_saphyr::NonFiniteFloatPolicy::Reject,
        with_snippet: false,
        budget: serde_saphyr::budget! {
            max_events: 512,
            max_nodes: MAX_NODES,
            max_depth: MAX_DEPTH,
            flow_nesting_limit: MAX_DEPTH,
            max_total_scalar_bytes: SOURCE_BYTES,
            max_documents: 1,
            max_aliases: 32,
            max_anchors: 32,
            max_recorded_anchor_events: 512,
            max_recorded_anchor_bytes: 16 * 1024,
            max_merge_keys: 32,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 512,
            max_replay_stack_depth: MAX_DEPTH,
            max_alias_expansions_per_anchor: 32,
        },
    };
    // never expose parser diagnostics: they can contain untrusted source text.
    match serde_saphyr::from_str_with_options::<Document>(source, options) {
        Ok(Document(Value::Mapping(fields))) => Ok(fields),
        Ok(_) => Err("YAML must be a mapping with string keys.".into()),
        Err(_) => {
            Err("YAML is invalid, unsupported, or too complex; simplify the metadata.".into())
        }
    }
}

struct Document(Value);

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Seed {
            budget: &mut Budget::default(),
            depth: 1,
        }
        .deserialize(deserializer)
        .map(Self)
    }
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    scalar_bytes: usize,
}

struct Seed<'a> {
    budget: &'a mut Budget,
    depth: usize,
}

impl Seed<'_> {
    fn scalar<E: de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        self.budget.scalar_bytes += bytes;
        if self.budget.scalar_bytes > SOURCE_BYTES {
            return Err(E::custom("decoded YAML exceeds 8 KiB"));
        }
        Ok(())
    }

    fn child(&mut self) -> Seed<'_> {
        Seed {
            budget: self.budget,
            depth: self.depth + 1,
        }
    }
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        self.budget.nodes += 1;
        if self.depth > MAX_DEPTH || self.budget.nodes > MAX_NODES {
            return Err(de::Error::custom("YAML exceeds node or depth limit"));
        }
        deserializer.deserialize_any(self)
    }
}

macro_rules! number_visitor {
    ($method:ident, $type:ty) => {
        fn $method<E: de::Error>(mut self, value: $type) -> Result<Value, E> {
            let text = value.to_string();
            self.scalar(text.len())?;
            Ok(Value::Number(text))
        }
    };
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bounded YAML metadata")
    }

    fn visit_str<E: de::Error>(mut self, value: &str) -> Result<Value, E> {
        self.scalar(value.len())?;
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(mut self, value: String) -> Result<Value, E> {
        self.scalar(value.len())?;
        Ok(Value::String(value))
    }

    fn visit_bool<E: de::Error>(mut self, value: bool) -> Result<Value, E> {
        self.scalar(if value { 4 } else { 5 })?;
        Ok(Value::Bool(value))
    }

    fn visit_unit<E: de::Error>(mut self) -> Result<Value, E> {
        self.scalar(4)?;
        Ok(Value::Null)
    }

    number_visitor!(visit_i64, i64);
    number_visitor!(visit_u64, u64);
    number_visitor!(visit_i128, i128);
    number_visitor!(visit_u128, u128);

    fn visit_f64<E: de::Error>(mut self, value: f64) -> Result<Value, E> {
        if !value.is_finite() {
            return Err(E::custom("non-finite YAML number"));
        }
        let text = value.to_string();
        self.scalar(text.len())?;
        Ok(Value::Number(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element_seed(self.child())? {
            values.push(value);
        }
        Ok(Value::Sequence(values))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        let mut fields = Vec::new();
        // deserialize_any preserves the key's YAML type instead of coercing it to String.
        while let Some(key) = map.next_key_seed(self.child())? {
            let Value::String(key) = key else {
                return Err(de::Error::custom("YAML mapping keys must be strings"));
            };
            if fields.iter().any(|(existing, _)| existing == &key) {
                return Err(de::Error::custom("duplicate YAML key"));
            }
            fields.push((key, map.next_value_seed(self.child())?));
        }
        Ok(Value::Mapping(fields))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(source: &str) -> Vec<(String, Value)> {
        parse(source).fields.unwrap()
    }

    #[test]
    fn snippets_quote_only_when_needed() {
        for text in [
            "", " padded", "padded ", "-item", "#tag", "a: b", "a #b", "a\nb", "a\tb", "\"quote",
        ] {
            let value = Value::String(text.into());
            let shown = snippet(&value, 0, false);
            assert!(shown.starts_with('"'), "{shown}");
            assert_eq!(fields(&format!("key: {shown}"))[0].1, value);
        }
        for text in [
            "plain",
            "two words",
            "a:b",
            "a#b",
            "can't",
            "path\\name",
            "é",
        ] {
            assert_eq!(snippet(&Value::String(text.into()), 0, false), text);
        }
    }

    #[test]
    fn snippets_quote_strings_that_read_as_other_scalars() {
        for text in [
            "true", "False", "null", "~", "yes", "off", "1", "1.5", "0x1f", "1e3", ".inf", "+1",
        ] {
            let value = Value::String(text.into());
            let shown = snippet(&value, 0, false);
            assert!(shown.starts_with('"'), "{shown}");
            assert_eq!(fields(&format!("key: {shown}"))[0].1, value);
        }
    }

    #[test]
    fn snippets_preserve_nested_blocks_and_empty_collections() {
        let value = fields("key: [{name: Ada, tags: [one, two]}, [], {}]")
            .remove(0)
            .1;
        let shown = snippet(&value, 1, false);
        assert_eq!(
            shown,
            "  -\n    name: Ada\n    tags:\n      - one\n      - two\n  - []\n  - {}"
        );
        assert_eq!(fields(&format!("key:\n{shown}"))[0].1, value);
        assert_eq!(snippet(&Value::Sequence(vec![]), 0, false), "[]");
        assert_eq!(snippet(&Value::Mapping(vec![]), 0, false), "{}");
    }

    #[test]
    fn snippets_stop_at_eight_kib_including_indentation_and_escaping() {
        let exact = Value::String("x".repeat(SOURCE_BYTES));
        assert_eq!(snippet(&exact, 0, false).len(), SOURCE_BYTES);
        assert_eq!(snippet(&exact, 1, false), "value too large; use Source");
        let escaped = Value::String("\n".repeat(SOURCE_BYTES / 2));
        assert_eq!(snippet(&escaped, 0, false), "value too large; use Source");
        let unicode = Value::String("é".repeat(SOURCE_BYTES / 2 + 1));
        assert_eq!(snippet(&unicode, 0, false), "value too large; use Source");
    }

    #[test]
    fn preserves_types_strings_and_mapping_order() {
        let result =
            fields("z: 42\na: true\nn: null\nq: '42'\ny: yes\nv: [false, 1.5, {nested: text}]\n");
        assert_eq!(result[0], ("z".into(), Value::Number("42".into())));
        assert_eq!(result[1], ("a".into(), Value::Bool(true)));
        assert_eq!(result[2].1, Value::Null);
        assert_eq!(result[3].1, Value::String("42".into()));
        assert_eq!(result[4].1, Value::String("yes".into()));
        assert_eq!(
            result[5].1,
            Value::Sequence(vec![
                Value::Bool(false),
                Value::Number("1.5".into()),
                Value::Mapping(vec![("nested".into(), Value::String("text".into()))])
            ])
        );
    }

    #[test]
    fn preserves_block_scalar_folding_and_chomping() {
        let result = fields(
            "literal: |\n  first\n  second\nfolded: >-\n  first\n  second\nkeep: |+\n  last\n\n",
        );
        assert_eq!(result[0].1, Value::String("first\nsecond\n".into()));
        assert_eq!(result[1].1, Value::String("first second".into()));
        assert_eq!(result[2].1, Value::String("last\n\n".into()));
    }

    #[test]
    fn expands_bounded_aliases_and_merges() {
        let result =
            fields("base: &base {name: demo}\ncopy: *base\nmerged: {<<: *base, extra: true}\n");
        assert_eq!(result[0].1, result[1].1);
        assert_eq!(
            result[2].1,
            Value::Mapping(vec![
                // serde-saphyr retains explicit entries first, then inherited entries.
                ("extra".into(), Value::Bool(true)),
                ("name".into(), Value::String("demo".into()))
            ])
        );
    }

    #[test]
    fn refuses_invalid_unsupported_and_non_mapping_yaml() {
        for source in [
            "a: [",
            "a: 1\na: 2",
            "true: value",
            "1: value",
            "null: value",
            "? [a, b]\n: value",
            "a: !custom value",
            "a: !include /etc/passwd",
            "a: .nan",
            "a: .inf",
            "a: -.inf",
            "[a, b]",
            "null",
            "hello",
            "a: 1\n---\nb: 2",
            "a: *missing",
            "a: &loop [*loop]",
        ] {
            let parsed = parse(source);
            assert!(parsed.fields.is_err(), "accepted {source:?}");
            assert_eq!(parsed.source, source);
            assert!(parsed.fields.unwrap_err().len() < 100);
        }
    }

    #[test]
    fn leaves_properties_literal_and_accepts_quoted_keys() {
        assert_eq!(
            fields("'true': ${HOME}\n'12': '$USER'"),
            vec![
                ("true".into(), Value::String("${HOME}".into())),
                ("12".into(), Value::String("$USER".into()))
            ]
        );
    }

    #[test]
    fn empty_and_comment_only_metadata_is_empty() {
        for source in ["", " \n\t\n", "# comment\n  # another\n", "{}"] {
            assert_eq!(fields(source), Vec::new());
        }
    }

    #[test]
    fn bounds_source_at_utf8_boundary_and_refuses_large_input() {
        let source = format!("key: {}", "é".repeat(9000));
        let parsed = parse(&source);
        assert!(parsed.truncated);
        assert!(parsed.source.len() <= SOURCE_BYTES);
        assert!(source.starts_with(&parsed.source));
        assert!(parsed.fields.is_err());
        assert!(!parse("key: value").truncated);
    }

    #[test]
    fn refuses_node_depth_scalar_and_alias_expansion_exhaustion() {
        let nodes = format!("items: [{}]", vec!["0"; 128].join(","));
        let depth = format!("items: {}0{}", "[".repeat(9), "]".repeat(9));
        let scalar = format!("key: '{}'", "x".repeat(SOURCE_BYTES));
        let aliases = format!(
            "base: &a '{}'\ncopies: [{}]",
            "x".repeat(1024),
            vec!["*a"; 16].join(",")
        );
        let bomb = "a: &a [x,x,x,x]\nb: &b [*a,*a,*a,*a]\nc: &c [*b,*b,*b,*b]\nd: [*c,*c,*c,*c]";
        for source in [&nodes, &depth, &scalar, &aliases, bomb] {
            assert!(parse(source).fields.is_err(), "accepted oversized YAML");
        }
        assert!(parse("items: [1,2,3]").fields.is_ok());
    }
}
