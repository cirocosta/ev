//! The shape of a model message, checked without decoding one. Admission
//! reads only the role, but a retained record decodes as a
//! `model::Message` when read, so the shape accepts exactly what that
//! decode accepts, with the same errors: the same names, field order,
//! optionality and value types, without copying text, arguments or
//! replay items.
use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, de};

use crate::model::{self, deserialize_default};

/// A `model::Message` as admission checks it.
#[derive(Debug, Deserialize)]
#[serde(rename = "Message", expecting = "struct Message")]
#[allow(dead_code)] // fields other than role are checked, not read.
pub(super) struct MessageShape<'a> {
    #[serde(borrow, default, deserialize_with = "text")]
    pub role: Cow<'a, str>,
    #[serde(default, deserialize_with = "deserialize_default")]
    phase: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    text: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    tool_calls: Each<ToolCallShape>,
    #[serde(default, deserialize_with = "deserialize_default")]
    tool_call_id: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    replay: Option<ReplayShape>,
    #[serde(default, deserialize_with = "deserialize_default")]
    attachments: Each<AttachmentShape>,
}
#[derive(Debug, Deserialize)]
#[serde(rename = "ToolCall", expecting = "struct ToolCall")]
#[allow(dead_code)] // checked, not read.
struct ToolCallShape {
    #[serde(default, deserialize_with = "deserialize_default")]
    id: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    name: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    arguments: Any,
}
#[derive(Debug, Deserialize)]
#[serde(rename = "Replay", expecting = "struct Replay")]
#[allow(dead_code)] // checked, not read.
pub(super) struct ReplayShape {
    #[serde(default, deserialize_with = "deserialize_default")]
    provider: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    model: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    items: Each<Any>,
    #[serde(default, deserialize_with = "deserialize_default")]
    argument_overrides: Each<(Str, Str)>,
}
#[derive(Debug, Deserialize)]
#[serde(rename = "Attachment", expecting = "struct Attachment")]
#[allow(dead_code)] // checked, not read.
pub(super) struct AttachmentShape {
    #[serde(rename = "ref", default, deserialize_with = "deserialize_default")]
    r#ref: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    name: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    mime: Str,
    #[serde(default, deserialize_with = "deserialize_default")]
    size: i64,
    #[serde(default, deserialize_with = "deserialize_default")]
    width: i64,
    #[serde(default, deserialize_with = "deserialize_default")]
    height: i64,
}

/// Breaks the build when a model type gains a field the shapes lack:
/// add it to the shape, then here.
#[allow(dead_code)] // never called; it only has to compile.
fn shapes_cover_every_field(
    message: &model::Message,
    call: &model::ToolCall,
    replay: &model::Replay,
    attachment: &model::Attachment,
) {
    let model::Message {
        role: _,
        phase: _,
        text: _,
        tool_calls: _,
        tool_call_id: _,
        replay: _,
        attachments: _,
        human_attachments: _, // runtime only, never deserialized
        reasoning_effort: _,
    } = message;
    let model::ToolCall {
        id: _,
        name: _,
        arguments: _,
    } = call;
    let model::Replay {
        provider: _,
        model: _,
        items: _,
        argument_overrides: _,
    } = replay;
    let model::Attachment {
        r#ref: _,
        name: _,
        mime: _,
        size: _,
        width: _,
        height: _,
    } = attachment;
}

/// A string or null, borrowed where the input allows.
pub(super) fn text<'de: 'a, 'a, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Cow<'a, str>, D::Error> {
    Ok(Option::<Text<'a>>::deserialize(deserializer)?.map_or_else(Cow::default, |text| text.0))
}
struct Text<'a>(Cow<'a, str>);
impl<'de: 'a, 'a> Deserialize<'de> for Text<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Borrow;
        impl<'de> Visitor<'de> for Borrow {
            type Value = Cow<'de, str>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Cow::Borrowed(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v.to_owned()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v))
            }
        }
        deserializer.deserialize_string(Borrow).map(Text)
    }
}

/// A string, as `String` checks it, without copying it.
#[derive(Debug, Default)]
pub(super) struct Str;
impl<'de> Deserialize<'de> for Str {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl Visitor<'_> for Check {
            type Value = Str;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(Str)
            }
        }
        deserializer.deserialize_string(Check)
    }
}

/// Any JSON value, as `serde_json::Value` checks it, without keeping
/// one: an object whose first key is one of `serde_json`'s private tokens
/// must hold a number or raw JSON in a string. Text decodes as one
/// exactly when it decodes as a `Value`, which `IgnoredAny` and
/// `RawValue` do not promise: they take nesting deeper than 128, lone
/// surrogates, and private tokens. Only numbers allocate.
#[derive(Debug, Default)]
pub struct Any;

const NUMBER_TOKEN: &str = "$serde_json::private::Number";
const RAW_TOKEN: &str = "$serde_json::private::RawValue";
impl<'de> Deserialize<'de> for Any {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl<'de> Visitor<'de> for Check {
            type Value = Any;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any valid JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_i128<E: de::Error>(self, v: i128) -> Result<Any, E> {
                serde_json::Number::deserialize(de::value::I128Deserializer::new(v)).map(|_| Any)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_u128<E: de::Error>(self, v: u128) -> Result<Any, E> {
                serde_json::Number::deserialize(de::value::U128Deserializer::new(v)).map(|_| Any)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_str<E>(self, _: &str) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_none<E>(self) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Any, D::Error> {
                Any::deserialize(deserializer)
            }
            fn visit_unit<E>(self) -> Result<Any, E> {
                Ok(Any)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Any, A::Error> {
                while seq.next_element::<Any>()?.is_some() {}
                Ok(Any)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Any, A::Error> {
                // like `Value`, read only the token's value and leave the
                // rest of such a map to the deserializer.
                match map.next_key::<Key>()? {
                    None => {}
                    Some(Key::Number) => {
                        map.next_value::<NumberText>()?;
                    }
                    Some(Key::Raw) => {
                        map.next_value::<RawText>()?;
                    }
                    Some(Key::Other) => {
                        map.next_value::<Any>()?;
                        while map.next_entry::<Str, Any>()?.is_some() {}
                    }
                }
                Ok(Any)
            }
        }
        deserializer.deserialize_any(Check)
    }
}
/// The first key of an object, as `Value` classifies it.
enum Key {
    Number,
    Raw,
    Other,
}
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl Visitor<'_> for Check {
            type Value = Key;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string key")
            }
            fn visit_str<E: de::Error>(self, key: &str) -> Result<Key, E> {
                Ok(match key {
                    NUMBER_TOKEN => Key::Number,
                    RAW_TOKEN => Key::Raw,
                    _ => Key::Other,
                })
            }
        }
        deserializer.deserialize_str(Check)
    }
}
/// A number token's value: a string holding a number.
struct NumberText;
impl<'de> Deserialize<'de> for NumberText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl Visitor<'_> for Check {
            type Value = NumberText;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("string containing a number")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<NumberText, E> {
                v.parse::<serde_json::Number>()
                    .map(|_| NumberText)
                    .map_err(E::custom)
            }
        }
        deserializer.deserialize_str(Check)
    }
}
/// A raw value token's value: a string holding JSON, which `Value`
/// decodes; only a crafted value holds one, so decoding it is rare.
struct RawText;
impl<'de> Deserialize<'de> for RawText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check;
        impl Visitor<'_> for Check {
            type Value = RawText;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("raw value")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<RawText, E> {
                serde_json::from_str::<serde_json::Value>(v)
                    .map(|_| RawText)
                    .map_err(E::custom)
            }
        }
        deserializer.deserialize_str(Check)
    }
}

/// A sequence of `T`, as `Vec<T>` checks it, without keeping one.
#[derive(Debug)]
pub(super) struct Each<T>(PhantomData<T>);
impl<T> Default for Each<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Each<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Check<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Check<T> {
            type Value = Each<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<T>()?.is_some() {}
                Ok(Each(PhantomData))
            }
        }
        deserializer.deserialize_seq(Check(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn valid_json(text: &str) -> bool {
        serde_json::from_str::<Any>(text).is_ok()
    }

    /// The old check's verdict and the shape's, error text included.
    fn verdicts(message: &Value) -> (Result<(), String>, Result<(), String>) {
        let old = model::Message::deserialize(message)
            .map(drop)
            .map_err(|e| e.to_string());
        let new = MessageShape::deserialize(message)
            .map(drop)
            .map_err(|e| e.to_string());
        (old, new)
    }
    fn assert_same(message: &Value) {
        let (old, new) = verdicts(message);
        assert_eq!(old, new, "{message}");
        // a journal line is checked from its text.
        let line = message.to_string();
        let old = serde_json::from_str::<model::Message>(&line)
            .map(drop)
            .map_err(|e| e.to_string());
        let new = serde_json::from_str::<MessageShape>(&line)
            .map(drop)
            .map_err(|e| e.to_string());
        assert_eq!(old, new, "{line}");
    }
    /// One value of every JSON type, with numbers an i64 takes and
    /// numbers it refuses, as `arbitrary_precision` parses them.
    fn values() -> Vec<Value> {
        let mut values = vec![
            Value::Null,
            json!(false),
            json!(true),
            json!(""),
            json!("text"),
            json!([]),
            json!([null]),
            json!([1, "x"]),
            json!({}),
            json!({"id":"x"}),
        ];
        for number in [
            "0",
            "-0",
            "1",
            "-1",
            "1.5",
            "1.50",
            "-0.0",
            "9223372036854775807",
            "9223372036854775808",
            "18446744073709551616",
            "1e400",
            "1e-1000",
        ] {
            values.push(serde_json::from_str(number).unwrap());
        }
        // serde_json's private tokens, which `Value` checks as the first
        // key of an object at any depth.
        let number = "$serde_json::private::Number";
        let raw = "$serde_json::private::RawValue";
        for token in [
            json!({number: "x"}),
            json!({number: "1"}),
            json!({number: 1}),
            json!({number: "1", "b": 2}),
            json!({"b": 2, number: "x"}),
            json!({raw: "[1"}),
            json!({raw: "[1]"}),
            json!({raw: 1}),
            json!({raw: format!(r#"{{"{number}":"x"}}"#)}),
        ] {
            values.push(json!({"a": token}));
            values.push(json!([[token]]));
            values.push(token);
        }
        values
    }
    /// A message holding `inner` in every place a model type can appear.
    fn places(inner: &Value) -> Vec<Value> {
        vec![
            inner.clone(),
            json!({"tool_calls": [inner]}),
            json!({"replay": inner}),
            json!({"attachments": [inner]}),
            json!({"tool_calls": inner}),
            json!({"attachments": inner}),
            json!({"replay": {"items": inner}}),
            json!({"replay": {"items": [inner]}}),
        ]
    }

    #[test]
    fn every_field_takes_the_types_the_model_takes() {
        let fields: &[&str] = &[
            // Message, then ToolCall, Replay and Attachment.
            "role",
            "phase",
            "text",
            "tool_calls",
            "tool_call_id",
            "replay",
            "attachments",
            "id",
            "name",
            "arguments",
            "provider",
            "model",
            "items",
            "ref",
            "mime",
            "size",
            "width",
            "height",
            "unknown",
        ];
        let values = values();
        for value in &values {
            for inner in [value.clone(), json!([value]), json!([null, value])] {
                for message in places(&inner) {
                    assert_same(&message);
                }
            }
            for field in fields {
                let mut object = json!({});
                object[*field] = value.clone();
                for message in places(&object) {
                    assert_same(&message);
                }
            }
        }
        // a struct decodes from a sequence of its fields in order.
        for message in [
            json!(["assistant", "", "hi", [], "", null, []]),
            json!([
                "assistant",
                "",
                "hi",
                [["id", "shell", {}]],
                "",
                ["p", "m", [1]],
                [["r", "n", "m", 1, 2, 3]]
            ]),
            json!(["assistant", "", "hi", [], "", null, [], "extra"]),
            json!(["assistant", 1]),
            json!([null, null, null, [[1]]]),
            json!({"attachments": [["r", "n", "m", "1"]]}),
            json!({"tool_calls": [["id", "name", "arguments", "extra"]]}),
        ] {
            assert_same(&message);
        }
    }

    /// Whether `Any` and `Value` take `text` alike.
    fn assert_same_verdict(text: &str) {
        let value = serde_json::from_str::<Value>(text).is_ok();
        assert_eq!(valid_json(text), value, "{text:?}");
    }
    /// `text` cut at every byte of short text, and at about 64 places
    /// in longer text, then with a NUL at those places.
    fn assert_mutations_alike(text: &str) {
        let step = (text.len() / 64).max(1);
        for at in (0..=text.len()).step_by(step) {
            let at = text.floor_char_boundary(at);
            assert_same_verdict(&text[..at]);
            assert_same_verdict(&format!("{}\0{}", &text[..at], &text[at..]));
        }
    }
    fn nested(depth: usize, inner: &str) -> [String; 2] {
        [
            format!("{}{inner}{}", "[".repeat(depth), "]".repeat(depth)),
            format!("{}{inner}{}", r#"{"a":"#.repeat(depth), "}".repeat(depth)),
        ]
    }

    #[test]
    fn any_accepts_exactly_what_value_accepts() {
        let number = "$serde_json::private::Number";
        let raw = "$serde_json::private::RawValue";
        let mut texts: Vec<String> = values().iter().map(Value::to_string).collect();
        for inner in [
            "1",
            "-0",
            "1.50",
            "1e400",
            "123456789012345678901234567890",
            r#""\ud800""#,
            r#""\udc00x""#,
            r#""\ud83d\ude00""#,
            r#""\ud83dx""#,
            r#"{"\ud800":1}"#,
            r#"{"a":1,"a":2}"#,
            r#"{"a":1,"a":{"b":[1,2]},"a":"x"}"#,
            &format!(r#"{{"{number}":"1"}}"#),
            &format!(r#"{{"{number}":"x"}}"#),
            &format!(r#"{{"{number}":1}}"#),
            &format!(r#"{{"{number}":"1","b":2}}"#),
            &format!(r#"{{"{number}":"1","{number}":"2"}}"#),
            &format!(r#"{{"b":2,"{number}":"x"}}"#),
            &format!(r#"{{"{raw}":"[1]"}}"#),
            &format!(r#"{{"{raw}":"[1"}}"#),
            &format!(r#"{{"{raw}":1}}"#),
            &format!(r#"{{"{raw}":"{{\"{number}\":\"x\"}}"}}"#),
            &format!(r#"{{"{raw}":"\"\\ud800\""}}"#),
            r#"{"\u0024serde_json::private::Number":"x"}"#,
            r#"{"\u0024serde_json::private::Number":"2"}"#,
            r#"{"\u0024serde_json::private::RawValue":"["}"#,
        ] {
            texts.push(inner.to_owned());
            // private tokens and the rest at every depth up to the limit.
            for depth in [1, 2, 127, 128, 129] {
                texts.extend(nested(depth, inner));
            }
        }
        for depth in [126, 127, 128, 129, 200] {
            texts.extend(nested(depth, "null"));
            texts.extend(nested(depth, "[]"));
            texts.extend(nested(depth, "{}"));
        }
        for text in [
            "{} ", "{}\r", "{}\r\n", " {}\t", "{}\0", "{}x", "{}{}", "", " ", "\r",
        ] {
            texts.push(text.to_owned());
        }
        for text in &texts {
            assert_same_verdict(text);
            for tail in [" ", "\r", "\r\n", "\n", "\0", ",", "]"] {
                assert_same_verdict(&format!("{text}{tail}"));
            }
            assert_mutations_alike(text);
        }
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut lines = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            for line in std::fs::read_to_string(&path)
                .unwrap()
                .split_inclusive('\n')
            {
                assert!(valid_json(line), "{}: {line}", path.display());
                assert_mutations_alike(line);
                lines += 1;
            }
        }
        assert!(lines > 100);
    }

    #[test]
    fn the_shape_keeps_the_role_it_borrowed() {
        let message = json!({"role":"assistant","text":"t"});
        let shape = MessageShape::deserialize(&message).unwrap();
        assert!(matches!(shape.role, Cow::Borrowed("assistant")));
        let message = json!({"role":null});
        let shape = MessageShape::deserialize(&message).unwrap();
        assert_eq!(shape.role, "");
    }

    #[test]
    fn fixture_messages_take_the_same_verdict() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut messages = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_none_or(|extension| extension != "jsonl")
            {
                continue;
            }
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let event: Value = serde_json::from_str(line).unwrap();
                if event["type"] == "message" {
                    let (old, new) = verdicts(&event["message"]);
                    assert_eq!(old, new, "{}: {line}", path.display());
                    messages += 1;
                }
            }
        }
        assert!(messages > 0);
    }
}
