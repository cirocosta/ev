//! A browser grant belongs to one connection and a particular viewer pane.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const ATTACH_QUERY: &str = "url";
pub const REVIEW_URL: &str = "ev-browser://review";
pub const MAX_TEXT: usize = 4096;
pub const MAX_LABEL: usize = 256;
pub const MAX_ELEMENTS: usize = 32;
pub const MAX_JSON: usize = 64 << 10;
pub const MAX_PNG: usize = 2 << 20;
pub const MAX_REPLY: usize = MAX_PNG + 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementRef {
    pub document: u64,
    pub element: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Open { url: String },
    Snapshot,
    Read { r#ref: ElementRef },
    Fill { r#ref: ElementRef, text: String },
    Click { r#ref: ElementRef },
    Screenshot { document: u64 },
}

impl Command {
    pub fn within_fixture_scope(&self) -> bool {
        match self {
            Self::Open { url } => url == REVIEW_URL,
            Self::Fill { r#ref, text } => {
                r#ref.document != 0 && r#ref.element != 0 && text.len() <= MAX_TEXT
            }
            Self::Read { r#ref } | Self::Click { r#ref } => {
                r#ref.document != 0 && r#ref.element != 0
            }
            Self::Screenshot { document } => *document != 0,
            Self::Snapshot => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    pub ticket: u64,
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerEvent {
    Ready { target: String },
    Dispatch(Dispatch),
    Revoked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    NotDispatched,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Click,
    Fill,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    pub r#ref: ElementRef,
    pub control: Control,
    pub label: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Opened {
        document: u64,
    },
    Snapshot {
        document: u64,
        text: String,
        elements: Vec<Element>,
    },
    Read {
        document: u64,
        text: String,
    },
    Changed {
        document: u64,
    },
    Failed {
        outcome: Outcome,
    },
    // kept out of JSON so a screenshot needs no second representation.
    #[serde(skip)]
    Screenshot(Arc<[u8]>),
}

impl Reply {
    pub fn matches(&self, command: &Command) -> bool {
        match (command, self) {
            (_, Self::Failed { .. }) => true,
            (Command::Open { .. }, Self::Opened { document }) => *document != 0,
            (Command::Read { r#ref }, Self::Read { document, text }) => {
                *document == r#ref.document && r#ref.document != 0 && text.len() <= MAX_TEXT
            }
            (
                Command::Snapshot,
                Self::Snapshot {
                    document,
                    text,
                    elements,
                },
            ) => {
                *document != 0
                    && text.len() <= MAX_TEXT
                    && elements.len() <= MAX_ELEMENTS
                    && elements.iter().all(|element| {
                        element.r#ref.document == *document
                            && element.r#ref.element != 0
                            && element.label.len() <= MAX_LABEL
                    })
            }
            (
                Command::Fill { r#ref, .. } | Command::Click { r#ref },
                Self::Changed { document },
            ) => *document >= r#ref.document && r#ref.document != 0,
            (Command::Screenshot { .. }, Self::Screenshot(bytes)) => {
                bytes.len() <= MAX_PNG && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            }
            _ => false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerMessage {
    Reply { ticket: u64, reply: Reply },
    Revoke,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_admits_only_bounded_results_from_its_document() {
        let command = serde_json::from_str::<Command>(
            r#"{"action":"read","ref":{"document":7,"element":3}}"#,
        )
        .unwrap();
        assert!(command.within_fixture_scope());
        for (document, len, admitted) in
            [(7, MAX_TEXT, true), (8, 1, false), (7, MAX_TEXT + 1, false)]
        {
            assert_eq!(
                Reply::Read {
                    document,
                    text: "a".repeat(len)
                }
                .matches(&command),
                admitted
            );
        }
    }
}
