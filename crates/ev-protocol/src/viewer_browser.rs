//! A browser grant belongs to one connection and a particular viewer notebook.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const ATTACH_QUERY: &str = "url";
pub const VERSION_HEADER: &str = "ev-viewer-browser-version";
pub const CURRENT_VERSION: &str = "2";
pub const REVIEW_URL: &str = "ev-browser://review";
pub const MAX_TABS: usize = 8;
pub const MAX_TEXT: usize = 4096;
pub const MAX_LABEL: usize = 256;
pub const MAX_ELEMENTS: usize = 32;
pub const MAX_OPTIONS: usize = 16;
pub const MAX_WAIT_MS: u32 = 5000;
pub const MAX_SCROLL: u16 = 10_000;
pub const MAX_JSON: usize = 64 << 10;
pub const MAX_PNG: usize = 2 << 20;
pub const MAX_REPLY: usize = MAX_PNG + 8;

/// The browser attachment's capabilities, negotiated independently of Ready.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Version {
    #[default]
    Legacy,
    Current,
}

impl Version {
    pub fn negotiate<'a>(mut values: impl Iterator<Item = &'a [u8]>) -> Self {
        if values.next() == Some(CURRENT_VERSION.as_bytes()) && values.next().is_none() {
            Self::Current
        } else {
            Self::Legacy
        }
    }

    pub fn supports(self, command: &Command) -> bool {
        self == Self::Current
            || matches!(
                command,
                Command::Open { .. }
                    | Command::Snapshot
                    | Command::Read { .. }
                    | Command::Wait { .. }
                    | Command::Fill { .. }
                    | Command::Click { .. }
                    | Command::Select { .. }
                    | Command::Scroll { .. }
                    | Command::Screenshot { .. }
            )
    }

    pub fn admits(self, command: &Command, reply: &Reply) -> bool {
        if self == Self::Legacy
            && let (Command::Scroll { document, .. }, Reply::Changed { document: returned }) =
                (command, reply)
        {
            return document == returned && *document != 0;
        }
        reply.matches(command)
    }
}

#[derive(Clone)]
pub struct Grant {
    pub target: String,
    pub version: Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementRef {
    pub document: u64,
    pub element: u32,
}

impl ElementRef {
    fn valid(self) -> bool {
        self.document != 0 && self.element != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Open {
        url: String,
    },
    Snapshot,
    Tabs,
    TabNew,
    TabSwitch {
        tab: String,
    },
    TabClose {
        tab: String,
    },
    Read {
        r#ref: ElementRef,
    },
    Wait {
        r#ref: ElementRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        timeout_ms: u32,
    },
    Fill {
        r#ref: ElementRef,
        text: String,
    },
    Click {
        r#ref: ElementRef,
    },
    Select {
        r#ref: ElementRef,
        text: String,
    },
    Scroll {
        document: u64,
        direction: Direction,
        amount: u16,
    },
    Back {
        document: u64,
    },
    Forward {
        document: u64,
    },
    Reload {
        document: u64,
    },
    Screenshot {
        document: u64,
    },
}

impl Command {
    pub fn within_fixture_scope(&self) -> bool {
        match self {
            Self::Open { url } => url == REVIEW_URL,
            Self::Fill { r#ref, text } => r#ref.valid() && text.len() <= MAX_TEXT,
            Self::Read { r#ref } | Self::Click { r#ref } => r#ref.valid(),
            Self::Wait {
                r#ref,
                text,
                timeout_ms,
            } => {
                r#ref.valid()
                    && (1..=MAX_WAIT_MS).contains(timeout_ms)
                    && text
                        .as_ref()
                        .is_none_or(|text| !text.is_empty() && text.len() <= MAX_LABEL)
            }
            Self::Select { r#ref, text } => {
                r#ref.valid() && !text.is_empty() && text.len() <= MAX_LABEL
            }
            Self::Scroll {
                document, amount, ..
            } => *document != 0 && (1..=MAX_SCROLL).contains(amount),
            Self::Back { document }
            | Self::Forward { document }
            | Self::Reload { document }
            | Self::Screenshot { document } => *document != 0,
            Self::Snapshot | Self::Tabs | Self::TabNew => true,
            Self::TabSwitch { tab } | Self::TabClose { tab } => tab_id(tab).is_some(),
        }
    }
}

/// Tab handles are opaque strings scoped by the current grant target.
pub fn tab_id(tab: &str) -> Option<u64> {
    if !crate::is_lower_hex(tab, 16) {
        return None;
    }
    u64::from_str_radix(tab, 16).ok().filter(|id| *id != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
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
    TimedOut,
    LastTab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Click,
    Fill,
    Select,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    pub r#ref: ElementRef,
    pub control: Control,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    pub tab: String,
    pub title: String,
    pub active: bool,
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
    Tabs {
        tabs: Vec<Tab>,
    },
    TabAdded {
        tab: String,
    },
    TabSelected {
        tab: String,
    },
    TabClosed {
        tab: String,
    },
    Read {
        document: u64,
        text: String,
    },
    Changed {
        document: u64,
    },
    Scrolled {
        document: u64,
        moved: bool,
    },
    Failed {
        outcome: Outcome,
    },
    // kept out of JSON so a screenshot needs no second representation.
    #[serde(skip)]
    Screenshot(Arc<[u8]>),
}

impl Reply {
    #[must_use]
    pub fn into_legacy(self) -> Self {
        match self {
            Self::Scrolled { document, .. } => Self::Changed { document },
            Self::Opened { .. }
            | Self::Snapshot { .. }
            | Self::Read { .. }
            | Self::Changed { .. }
            | Self::Screenshot(_)
            | Self::Failed {
                outcome: Outcome::NotDispatched | Outcome::Unknown | Outcome::TimedOut,
            } => self,
            _ => Self::Failed {
                outcome: Outcome::Unknown,
            },
        }
    }

    pub fn matches(&self, command: &Command) -> bool {
        match (command, self) {
            (
                _,
                Self::Failed {
                    outcome: Outcome::NotDispatched | Outcome::Unknown,
                },
            )
            | (
                Command::Wait { .. } | Command::TabSwitch { .. },
                Self::Failed {
                    outcome: Outcome::TimedOut,
                },
            )
            | (
                Command::TabClose { .. },
                Self::Failed {
                    outcome: Outcome::LastTab,
                },
            ) => true,
            (Command::Tabs, Self::Tabs { tabs }) => {
                !tabs.is_empty()
                    && tabs.len() <= MAX_TABS
                    && tabs.iter().filter(|tab| tab.active).count() == 1
                    && tabs.iter().enumerate().all(|(i, tab)| {
                        tab_id(&tab.tab).is_some()
                            && tab.title.len() <= MAX_LABEL
                            && tabs[..i].iter().all(|other| other.tab != tab.tab)
                    })
            }
            (Command::TabNew, Self::TabAdded { tab }) => tab_id(tab).is_some(),
            (Command::TabSwitch { tab }, Self::TabSelected { tab: selected })
            | (Command::TabClose { tab }, Self::TabClosed { tab: selected }) => {
                tab == selected && tab_id(tab).is_some()
            }
            (Command::Open { .. }, Self::Opened { document }) => *document != 0,
            (
                Command::Back { document }
                | Command::Forward { document }
                | Command::Reload { document },
                Self::Opened { document: opened },
            ) => *document != 0 && opened > document,
            (
                Command::Read { r#ref } | Command::Wait { r#ref, .. },
                Self::Read { document, text },
            ) => *document == r#ref.document && r#ref.document != 0 && text.len() <= MAX_TEXT,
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
                            && element.r#ref.valid()
                            && element.label.len() <= MAX_LABEL
                            && (element.control == Control::Select || element.options.is_empty())
                            && element.options.len() <= MAX_OPTIONS
                            && element
                                .options
                                .iter()
                                .all(|label| !label.is_empty() && label.len() <= MAX_LABEL)
                    })
            }
            (
                Command::Fill { r#ref, .. }
                | Command::Click { r#ref }
                | Command::Select { r#ref, .. },
                Self::Changed { document },
            ) => *document >= r#ref.document && r#ref.document != 0,
            (
                Command::Scroll { document, .. },
                Self::Scrolled {
                    document: returned, ..
                },
            ) => document == returned && *document != 0,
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
    fn browser_versions_admit_document_matched_scroll_replies() {
        assert_eq!(
            Version::negotiate([b"2".as_slice()].into_iter()),
            Version::Current
        );
        for headers in [
            vec![],
            vec![b"3".as_slice()],
            vec![b"2,2".as_slice()],
            vec![b"2".as_slice(), b"2".as_slice()],
        ] {
            assert_eq!(Version::negotiate(headers.into_iter()), Version::Legacy);
        }
        let scroll = Command::Scroll {
            document: 7,
            direction: Direction::Down,
            amount: 12,
        };
        let legacy = Reply::Changed { document: 7 };
        let precise = Reply::Scrolled {
            document: 7,
            moved: false,
        };
        assert!(Version::Legacy.admits(&scroll, &legacy));
        assert!(!Version::Legacy.admits(&scroll, &Reply::Changed { document: 9 }));
        assert!(!Version::Current.admits(&scroll, &legacy));
        assert!(Version::Current.admits(&scroll, &precise));
        assert!(Version::Legacy.admits(&scroll, &precise));
        assert!(!Version::Legacy.admits(
            &scroll,
            &Reply::Scrolled {
                document: 9,
                moved: true
            }
        ));
    }

    #[test]
    fn notebook_replies_are_bounded_and_match_the_exact_tab() {
        let active = "0000000000000001";
        let other = "0000000000000002";
        let entry = |tab: &str, active| Tab {
            tab: tab.into(),
            title: "Review notebook".into(),
            active,
        };
        let listed = Reply::Tabs {
            tabs: vec![entry(active, true), entry(other, false)],
        };
        assert!(listed.matches(&Command::Tabs));
        assert!(
            !Reply::Tabs {
                tabs: vec![entry(active, true), entry(active, false)]
            }
            .matches(&Command::Tabs)
        );
        assert!(
            !Reply::Tabs {
                tabs: vec![entry(active, false)]
            }
            .matches(&Command::Tabs)
        );

        let switch = Command::TabSwitch { tab: other.into() };
        assert!(switch.within_fixture_scope());
        assert!(Reply::TabSelected { tab: other.into() }.matches(&switch));
        assert!(!Reply::TabSelected { tab: active.into() }.matches(&switch));
        assert!(
            !Command::TabClose {
                tab: "0000000000000000".into()
            }
            .within_fixture_scope()
        );
        let refused = Reply::Failed {
            outcome: Outcome::LastTab,
        };
        assert!(!refused.matches(&switch));
        assert!(refused.matches(&Command::TabClose { tab: other.into() }));
    }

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

    #[test]
    fn waits_selects_and_scrolls_stay_in_scope() {
        let observed = ElementRef {
            document: 7,
            element: 1,
        };
        let wait = Command::Wait {
            r#ref: observed,
            text: None,
            timeout_ms: MAX_WAIT_MS,
        };
        assert!(wait.within_fixture_scope());
        let over_budget = Command::Wait {
            r#ref: observed,
            text: None,
            timeout_ms: MAX_WAIT_MS + 1,
        };
        assert!(!over_budget.within_fixture_scope());
        let timeout = Reply::Failed {
            outcome: Outcome::TimedOut,
        };
        assert!(timeout.matches(&wait));

        let scroll = Command::Scroll {
            document: 7,
            direction: Direction::Down,
            amount: MAX_SCROLL,
        };
        assert!(scroll.within_fixture_scope());
        for moved in [false, true] {
            assert!(Reply::Scrolled { document: 7, moved }.matches(&scroll));
            assert!(!Reply::Scrolled { document: 8, moved }.matches(&scroll));
        }
        assert!(!Reply::Changed { document: 7 }.matches(&scroll));
        assert!(!timeout.matches(&scroll));

        let select = Command::Select {
            r#ref: observed,
            text: "Ready".into(),
        };
        assert!(select.within_fixture_scope());
        for (control, count, admitted) in [
            (Control::Select, MAX_OPTIONS, true),
            (Control::Select, MAX_OPTIONS + 1, false),
            (Control::Click, 1, false),
        ] {
            let reply = Reply::Snapshot {
                document: 7,
                text: "Choose".into(),
                elements: vec![Element {
                    r#ref: observed,
                    control,
                    label: "Status".into(),
                    options: vec!["Ready".into(); count],
                }],
            };
            assert_eq!(reply.matches(&Command::Snapshot), admitted);
        }
    }

    #[test]
    fn history_only_completes_with_a_fresh_document() {
        for action in ["back", "forward", "reload"] {
            let args = serde_json::json!({"action":action,"document":7});
            let command = serde_json::from_value::<Command>(args).unwrap();
            assert!(command.within_fixture_scope());
            assert!(Reply::Opened { document: 8 }.matches(&command));
            assert!(!Reply::Opened { document: 7 }.matches(&command));
            assert!(!Reply::Opened { document: 6 }.matches(&command));
            assert!(!Reply::Changed { document: 8 }.matches(&command));
        }
        assert!(!Command::Back { document: 0 }.within_fixture_scope());
    }
}
