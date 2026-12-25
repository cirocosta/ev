//! The ids of the hit regions a row's chunk carries. A region's id is a
//! `u64` the chunk stores beside its rectangle; the feed view decodes it
//! when a click lands there, and looks the rest up in the row it hit
//! (the row's id comes with the click), so an id holds no strings.
//!
//! Every region is interactive, so every id has the toolkit's `LINK` bit,
//! which makes the pointer a hand over it.

use ev_ui::LINK;

/// What a click on a region of a row asks for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    /// Opens or closes the row (a tool line, a group, a turn).
    Fold,
    /// Opens the link of the span at this index of the row's text block.
    Link(u32),
    /// "Show full output", "Show more lines" or "Show less": opens or
    /// closes the first chunk of the result the row belongs to.
    ShowMore,
    /// Opens the child session of a `Child` row in a tab.
    OpenChild,
    /// Opens the file of a diff.
    OpenFile,
    /// Opens the settings of the connection whose key is missing.
    OpenSettings,
    /// Moves the keyboard to the composer, where a question is answered.
    Composer,
    /// "Show more", "Show less", "View more" or "View less": opens or
    /// closes the message the row is part of.
    Clip,
    /// Opens the attachment at this index of an attachments row in the
    /// preview over the window.
    Preview(u32),
    /// Expands a ready SVG fence in the shared image preview.
    ExpandSvg,
    /// Expands an inline workspace raster image.
    WorkspaceRaster,
    /// Switches the diagram or picture of the row between its drawing and
    /// its source.
    Source,
    /// Restores the ready inline Mermaid overview.
    Fit,
    /// "Approve" (`true`) or "Deny" (`false`) on an approval that waits.
    Decide(bool),
    /// "Context" at a turn's end line, for a turn with no prompt bubble to
    /// carry the button: opens the Transcript of that turn.
    Context,
    /// The file at this index of the files a turn changed: opens its diff.
    Edited(u32),
    /// "Review changes" over those files.
    ReviewEdits,
    /// A control of a nonblocking question card.
    Card(CardAct),
}

/// What a control of a nonblocking question card asks for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CardAct {
    /// Opens the reply panel in the composer.
    Reply,
    /// Folds the card to a line; it stays open on the owner.
    Later,
    /// Unfolds a card put away with Later.
    Show,
    /// Queues the saved answer again after its delivery was interrupted.
    Resume,
    /// Sends again, exactly, an operation whose answer was lost.
    Retry,
}

impl CardAct {
    const ALL: [Self; 5] = [
        Self::Reply,
        Self::Later,
        Self::Show,
        Self::Resume,
        Self::Retry,
    ];
}

// ready Mermaid canvas press; it carries no source or row index.
pub(crate) const EXPAND: u64 = LINK | (14 << 32);
// explicit feed header action, separate from the canvas geometry used by gestures.
pub(crate) const EXPAND_CONTROL: u64 = LINK | (16 << 32);
// a preview image's Retry and its open action: kinds no `Hit` uses, as a
// ready diagram's `Hit` places share the same preview chunk
pub(crate) const IMAGE_RETRY: u64 = LINK | (19 << 32);
pub(crate) const IMAGE_OPEN: u64 = LINK | (20 << 32);

// No LINK bit: these rectangles do not affect the pointer or selection.
pub(crate) const FILE_MENU: u64 = 1 << 40;
pub(crate) const SESSION_MENU: u64 = 2 << 40;

const KIND_SHIFT: u32 = 32;

impl Hit {
    /// The region id.
    pub fn id(self) -> u64 {
        let (kind, payload) = match self {
            Self::Fold => (1, 0),
            Self::Link(span) => (2, u64::from(span)),
            Self::ShowMore => (3, 0),
            Self::OpenChild => (4, 0),
            Self::OpenFile => (5, 0),
            Self::OpenSettings => (6, 0),
            Self::Composer => (7, 0),
            Self::Clip => (8, 0),
            Self::Preview(index) => (9, u64::from(index)),
            Self::Source => (10, 0),
            Self::Decide(approved) => (12, u64::from(approved)),
            Self::Context => (13, 0),
            Self::Fit => (15, 0),
            Self::ExpandSvg => (17, 0),
            Self::Card(act) => (21, act as u64),
            Self::WorkspaceRaster => (22, 0),
            Self::Edited(index) => (23, u64::from(index)),
            Self::ReviewEdits => (24, 0),
        };
        LINK | (kind << KIND_SHIFT) | payload
    }

    /// The request a region id stands for, if it is one of ours.
    pub fn decode(id: u64) -> Option<Self> {
        if id & LINK == 0 {
            return None;
        }
        let payload = id & 0xffff_ffff;
        Some(match (id & !LINK) >> KIND_SHIFT {
            1 => Self::Fold,
            2 => Self::Link(u32::try_from(payload).ok()?),
            3 => Self::ShowMore,
            4 => Self::OpenChild,
            5 => Self::OpenFile,
            6 => Self::OpenSettings,
            7 => Self::Composer,
            8 => Self::Clip,
            9 => Self::Preview(u32::try_from(payload).ok()?),
            10 => Self::Source,
            12 => Self::Decide(payload != 0),
            13 => Self::Context,
            15 => Self::Fit,
            17 if payload == 0 => Self::ExpandSvg,
            21 => Self::Card(*CardAct::ALL.get(usize::try_from(payload).ok()?)?),
            22 if payload == 0 => Self::WorkspaceRaster,
            23 => Self::Edited(u32::try_from(payload).ok()?),
            24 if payload == 0 => Self::ReviewEdits,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hit_round_trips() {
        for hit in [
            Hit::Fold,
            Hit::Link(0),
            Hit::Link(77),
            Hit::ShowMore,
            Hit::OpenChild,
            Hit::OpenFile,
            Hit::OpenSettings,
            Hit::Composer,
            Hit::Clip,
            Hit::Preview(0),
            Hit::Preview(3),
            Hit::Source,
            Hit::Decide(false),
            Hit::Decide(true),
            Hit::Context,
            Hit::Fit,
            Hit::ExpandSvg,
            Hit::WorkspaceRaster,
            Hit::Edited(0),
            Hit::Edited(4),
            Hit::ReviewEdits,
            Hit::Card(CardAct::Reply),
            Hit::Card(CardAct::Later),
            Hit::Card(CardAct::Show),
            Hit::Card(CardAct::Resume),
            Hit::Card(CardAct::Retry),
        ] {
            assert_eq!(Hit::decode(hit.id()), Some(hit));
            assert_ne!(hit.id() & LINK, 0, "{hit:?} shows the hand");
        }
        assert_eq!(Hit::decode(5), None);
        assert_eq!(Hit::decode(LINK | (99 << 32)), None);
    }

    #[test]
    fn secondary_labels_are_not_primary_actions() {
        for id in [FILE_MENU, SESSION_MENU, SESSION_MENU + 1] {
            assert_eq!(Hit::decode(id), None);
            assert_eq!(Hit::decode(LINK | id), None);
        }
    }

    #[test]
    fn every_region_id_is_distinct() {
        let mut ids: Vec<u64> = [
            Hit::Fold,
            Hit::Link(0),
            Hit::ShowMore,
            Hit::OpenChild,
            Hit::OpenFile,
            Hit::OpenSettings,
            Hit::Composer,
            Hit::Clip,
            Hit::Preview(0),
            Hit::Source,
            Hit::Decide(false),
            Hit::Decide(true),
            Hit::Context,
            Hit::Fit,
            Hit::ExpandSvg,
            Hit::Edited(0),
            Hit::ReviewEdits,
        ]
        .map(Hit::id)
        .to_vec();
        ids.extend([EXPAND, EXPAND_CONTROL, IMAGE_RETRY, IMAGE_OPEN]);
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "two regions share an id");
    }
}
