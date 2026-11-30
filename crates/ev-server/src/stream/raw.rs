//! Projecting a replay record without decoding the values it keeps.
//!
//! Only the objects on the way to what a view removes are read, as
//! members whose values stay as written; everything else is copied back
//! byte for byte, so a record is neither unescaped nor escaped again.
use super::EventView;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::fmt;

/// The record takes the decoded projection instead: it is not an object,
/// is not JSON, holds a key twice, which a decoded record keeps the last
/// of, or may name a `serde_json` private token, which a decoded record
/// reads as a number or raw JSON rather than an object.
pub(super) struct Fallback;

/// What projecting one record changes.
pub(super) enum Plan<'a> {
    /// The record's object at `key` loses its `replay`.
    Replay {
        event: Object<'a>,
        key: &'static str,
        inner: Object<'a>,
    },
    /// The compact view of a message: no `replay`, and an edit keeps only
    /// its path.
    Message {
        event: Object<'a>,
        message: Object<'a>,
        edit: Option<(Object<'a>, Object<'a>)>,
    },
}

/// How `line` changes in `view`, if it does.
pub(super) fn plan(line: &[u8], view: EventView) -> Result<Option<Plan<'_>>, Fallback> {
    let text = std::str::from_utf8(line).map_err(|_| Fallback)?;
    if ev_protocol::authority::private_token(text) {
        return Err(Fallback);
    }
    let event = object(text)?;
    let plan = match event.get("type").and_then(string).as_deref() {
        Some("compact") => match member(&event, "compact")? {
            Some(inner) if private(inner.get("replay"))? => Some(Plan::Replay {
                event,
                key: "compact",
                inner,
            }),
            _ => None,
        },
        Some("message") => match (member(&event, "message")?, view) {
            (Some(message), EventView::Compact) => {
                let edit = match member(&message, "facts")? {
                    Some(facts) => member(&facts, "edit")?.map(|edit| (facts, edit)),
                    None => None,
                };
                let trims = edit
                    .as_ref()
                    .is_some_and(|(_, edit)| edit.0.iter().any(|(key, _)| key != "path"));
                (message.get("replay").is_some() || trims).then_some(Plan::Message {
                    event,
                    message,
                    edit,
                })
            }
            (Some(message), EventView::Full) if private(message.get("replay"))? => {
                Some(Plan::Replay {
                    event,
                    key: "message",
                    inner: message,
                })
            }
            _ => None,
        },
        _ => None,
    };
    Ok(plan)
}

impl Plan<'_> {
    /// Write the projected record, without its newline.
    pub(super) fn write(&self, out: &mut Vec<u8>) -> serde_json::Result<()> {
        match self {
            Plan::Replay { event, key, inner } => write(out, event, |name, out| {
                if name != *key {
                    return Ok(Member::Keep);
                }
                write(out, inner, |name, _| {
                    Ok(Member::keep_unless(name == "replay"))
                })?;
                Ok(Member::Written)
            }),
            Plan::Message {
                event,
                message,
                edit,
            } => write(out, event, |name, out| {
                if name != "message" {
                    return Ok(Member::Keep);
                }
                write(out, message, |name, out| match (name, edit) {
                    ("replay", _) => Ok(Member::Drop),
                    ("facts", Some((facts, edit))) => {
                        write(out, facts, |name, out| {
                            if name != "edit" {
                                return Ok(Member::Keep);
                            }
                            write(out, edit, |name, _| Ok(Member::keep_unless(name != "path")))?;
                            Ok(Member::Written)
                        })?;
                        Ok(Member::Written)
                    }
                    _ => Ok(Member::Keep),
                })?;
                Ok(Member::Written)
            }),
        }
    }
}

/// What becomes of one member as its object is written.
enum Member {
    Keep,
    Drop,
    /// Its value was written in its place.
    Written,
}

impl Member {
    fn keep_unless(drop: bool) -> Self {
        if drop { Self::Drop } else { Self::Keep }
    }
}

/// Write `object`, asking `member` of each member in turn; a member it
/// writes is given its key first.
fn write(
    out: &mut Vec<u8>,
    object: &Object<'_>,
    mut member: impl FnMut(&str, &mut Vec<u8>) -> serde_json::Result<Member>,
) -> serde_json::Result<()> {
    out.push(b'{');
    let mut first = true;
    for (key, value) in &object.0 {
        let start = out.len();
        if !first {
            out.push(b',');
        }
        serde_json::to_writer(&mut *out, key.as_ref())?;
        out.push(b':');
        match member(key, out)? {
            Member::Keep => out.extend_from_slice(value.get().as_bytes()),
            Member::Written => {}
            Member::Drop => {
                out.truncate(start);
                continue;
            }
        }
        first = false;
    }
    out.push(b'}');
    Ok(())
}

/// Whether a `replay` holds an item only a model reads back.
fn private(replay: Option<&RawValue>) -> Result<bool, Fallback> {
    let Some(replay) = replay.map(object_of).transpose()?.flatten() else {
        return Ok(false);
    };
    let Some(items) = replay
        .get("items")
        .and_then(|items| serde_json::from_str::<Vec<&RawValue>>(items.get()).ok())
    else {
        return Ok(false);
    };
    for item in items {
        let Some(item) = object_of(item)? else {
            continue;
        };
        if matches!(
            item.get("type").and_then(string).as_deref(),
            Some("reasoning" | "compaction" | "compaction_summary")
        ) || item.get("encrypted_content").is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The object at `key` in `object`, if there is one.
fn member<'a>(object: &Object<'a>, key: &str) -> Result<Option<Object<'a>>, Fallback> {
    object.get(key).map_or(Ok(None), object_of)
}

/// The object `raw` holds, or `None` for any other value.
fn object_of(raw: &RawValue) -> Result<Option<Object<'_>>, Fallback> {
    if raw.get().starts_with('{') {
        object(raw.get()).map(Some)
    } else {
        Ok(None)
    }
}

/// The object `text` holds, read as members.
fn object(text: &str) -> Result<Object<'_>, Fallback> {
    let object = serde_json::from_str::<Object<'_>>(text).map_err(|_| Fallback)?;
    if repeats(&object.0) {
        return Err(Fallback);
    }
    Ok(object)
}

/// Objects up to this wide are checked for a repeated key pair by pair,
/// without allocating; wider ones sort their keys.
const PAIRWISE: usize = 16;

/// Whether any key of `members` appears twice.
fn repeats(members: &[(Cow<'_, str>, &RawValue)]) -> bool {
    if members.len() <= PAIRWISE {
        return members
            .iter()
            .enumerate()
            .any(|(at, (key, _))| members[..at].iter().any(|(other, _)| other == key));
    }
    let mut keys: Vec<&str> = members.iter().map(|(key, _)| key.as_ref()).collect();
    keys.sort_unstable();
    keys.windows(2).any(|pair| pair[0] == pair[1])
}

/// The string `raw` holds, unescaped only if it must be.
fn string(raw: &RawValue) -> Option<Cow<'_, str>> {
    serde_json::from_str::<Key<'_>>(raw.get())
        .ok()
        .map(|key| key.0)
}

/// An object's members in order: keys decoded, values as written.
pub(super) struct Object<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'a> Object<'a> {
    fn get(&self, key: &str) -> Option<&'a RawValue> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| *value)
    }
}

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Object<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Object<'de>, M::Error> {
                let mut members = Vec::with_capacity(map.size_hint().unwrap_or(8));
                while let Some((key, value)) = map.next_entry::<Key<'de>, &'de RawValue>()? {
                    members.push((key.0, value));
                }
                Ok(Object(members))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

/// A string borrowed from the record unless it holds an escape.
struct Key<'a>(Cow<'a, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Text;
        impl<'de> Visitor<'de> for Text {
            type Value = Key<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string")
            }
            fn visit_borrowed_str<E: Error>(self, text: &'de str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Borrowed(text)))
            }
            fn visit_str<E: Error>(self, text: &str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(text.to_owned())))
            }
            fn visit_string<E: Error>(self, text: String) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(text)))
            }
        }
        deserializer.deserialize_str(Text)
    }
}
