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
