//! Home's unsent content only. Requests, routes, upload handles, field history
//! and widget identities have no durable meaning.
use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::{Aim, Desk, HomeDraft, Kind, Mention};
use crate::chrome::refs::{Pill, Refs};
use crate::record::workbench::SavedChip;

// Bound widget reconstruction as well as the encoded bytes.
const MAX_IMAGES: usize = 256;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Payload<'a> {
    text: Cow<'a, str>,
    labels: Cow<'a, str>,
    mentions: Cow<'a, [Mention]>,
    pinned: Option<Cow<'a, str>>,
    aim: Option<Aim>,
    pills: Cow<'a, [Pill]>,
    literal: Cow<'a, [Range<usize>]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovered: Option<Vec<ev_protocol::VolumeInput>>,
    reselect_pull: Option<Cow<'a, str>>,
    images: Vec<Cow<'a, str>>,
}

impl Payload<'_> {
    fn empty(&self) -> bool {
        self.text.is_empty()
            && self.labels.is_empty()
            && self.mentions.is_empty()
            && self.aim.is_none()
            && self.pills.is_empty()
            && self.recovered.as_ref().is_none_or(Vec::is_empty)
            && self.images.is_empty()
    }

    fn unpack(self) -> Result<(HomeDraft, Vec<SavedChip>), String> {
        if self.images.len() > MAX_IMAGES {
            return Err("too many Home images".into());
        }
        let text = self.text.into_owned();
        let refs = if let Some(inputs) = self.recovered {
            if !self.pills.is_empty() || !self.literal.is_empty() {
                return Err("recovered Home prompt has inline references".into());
            }
            Refs::recorded(&inputs)?
        } else {
            Refs::from_saved(&text, self.pills.into_owned(), self.literal.into_owned())
                .ok_or("invalid Home reference spans or source")?
        };
        let images = self
            .images
            .into_iter()
            .map(|name| SavedChip {
                name: name.into_owned(),
                ..SavedChip::default()
            })
            .collect();
        Ok((
            HomeDraft {
                text,
                refs,
                labels: self.labels.into_owned(),
                mentions: self.mentions.into_owned(),
                pinned: self.pinned.map(Cow::into_owned),
                pull: None,
                reselect_pull: self.reselect_pull.map(Cow::into_owned),
                aim: self.aim,
            },
            images,
        ))
    }
}

struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > crate::record::draft_payload::LIMIT - self.0.len() {
            return Err(io::Error::other("Home draft exceeds 1 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Desk {
    pub(crate) fn restore_home_draft(&mut self) {
        match self
            .restored
            .home_draft
            .take()
            .map(|r| r.and_then(Payload::unpack))
        {
            Some(Ok((draft, images))) => {
                self.home_kept = draft;
                if !images.is_empty() {
                    self.home_image_notice = Some(self.home_images.restore(&images));
                }
            }
            Some(Err(e)) => {
                self.restored.home_draft = Some(Err(format!(
                    "Home draft unavailable: {e}. Restore the original record and relaunch, or discard it."
                )));
            }
            None => {}
        }
    }

    /// Only called at the drained-input Quit fence, including before accepting
    /// a receipt. Home may have changed since the flush was launched.
    pub(crate) fn capture_home_for_quit(&self) -> Result<(), String> {
        let Some(persist) = &self.persist else {
            return Ok(());
        };
        let (text, labels, mentions, pinned, aim, refs, pull, reselect) =
            if let Some(s) = self.start.as_ref().filter(|s| s.kind == Kind::Home) {
                (
                    s.message.text(),
                    s.labels.text(),
                    &s.mentions,
                    &s.pinned,
                    s.aim,
                    &s.refs,
                    s.pull.as_ref(),
                    &s.reselect_pull,
                )
            } else {
                let s = &self.home_kept;
                (
                    s.text.as_str(),
                    s.labels.as_str(),
                    &s.mentions,
                    &s.pinned,
                    s.aim,
                    &s.refs,
                    s.pull.as_ref(),
                    &s.reselect_pull,
                )
            };
        if !Refs::valid_spans(text, &refs.pills, &refs.literal) {
            return Err(
                "Home reference spans do not match the draft. Edit the references before quitting."
                    .into(),
            );
        }
        let pull = pull.filter(|(_, url)| refs.pills.iter().any(|p| &p.source.url == url));
        if self.home_images.chips().len() > MAX_IMAGES {
            return Err("Home can keep at most 256 image descriptors".into());
        }
        let mut draft = Payload {
            text: text.into(),
            labels: labels.into(),
            mentions: mentions.as_slice().into(),
            pinned: pull
                .map(|(scope, _)| scope.machine.as_ref())
                .or(pinned.as_deref())
                .map(Cow::Borrowed),
            aim,
            pills: refs.pills.as_slice().into(),
            literal: refs.literal.as_slice().into(),
            recovered: refs.literal_prompt().then(|| refs.inputs()),
            reselect_pull: pull
                .map(|(_, url)| url.as_str())
                .or_else(|| {
                    reselect
                        .as_deref()
                        .filter(|url| refs.pills.iter().any(|p| p.source.url == *url))
                })
                .map(Cow::Borrowed),
            images: self
                .home_images
                .chips()
                .iter()
                .map(|c| Cow::Borrowed(c.name.as_str()))
                .collect(),
        };
        if self
            .restored
            .home_draft
            .as_ref()
            .is_some_and(Result::is_err)
        {
            return if draft.empty() {
                Ok(())
            } else {
                Err("Recover or discard the unavailable Home draft first.".into())
            };
        }
        if draft.empty() {
            persist.home_draft(None);
        } else {
            // Without a routed pull, machine mention or pin, Home shows the
            // current default. Keep that name, not the next launch's default.
            if draft.pinned.is_none() && !mentions.iter().any(|m| matches!(m, Mention::Machine(_)))
            {
                draft.pinned = self.default_machine().map(Cow::Owned);
            }
            // Most payloads are just text and the fixed envelope. Avoid
            // growing and copying that buffer while handling Quit.
            let capacity = text.len().saturating_add(256);
            let mut bytes = Limited(Vec::with_capacity(
                capacity.min(crate::record::draft_payload::LIMIT),
            ));
            serde_json::to_writer(&mut bytes, &draft).map_err(|e| e.to_string())?;
            persist.home_draft(Some(String::from_utf8(bytes.0).expect("JSON is UTF-8")));
        }
        Ok(())
    }
}
