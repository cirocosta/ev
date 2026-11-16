//! The card a shell reference shows on hover: an `ev:ref/...` link of an
//! answer that the server resolved to a call of the session shows that
//! call's command and how it ended, under the pointer, in the popup look.
//!
//! The words are made when the pointer reaches another reference or the
//! call changes, not each frame; a reference the session holds no call
//! for shows nothing.

use std::sync::Arc;

use ev_draw::geom::Point;
use ev_live::RowBody;
use ev_live::row::model::LinkTarget;
use ev_ui::surface::SurfaceHit;
use ev_ui::{Align, Anchor, Id, Sizing, Ui};

use crate::chrome::popup::Popup;
use crate::feed::hit::Hit;
use crate::feed::paint::fmt;
use crate::feed::view::FeedTab;
use crate::theme::Styles;

/// The widest a card shows.
const WIDTH: f32 = 520.0;
/// From the pointer to the card's corner.
const OFFSET: (f32, f32) = (12.0, 16.0);

/// The words of the card of one call, as last made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefCard {
    /// The call's row and revision the words were made from.
    pub row: u64,
    pub rev: u32,
    /// `$ ` and the command.
    pub command: Arc<str>,
    /// How it ended and how long it took ("Failed · exit 1 in 2.1s"),
    /// or empty.
    pub status: Arc<str>,
}

/// The call the link under the pointer cites, when the pointer is on a
/// shell reference the server resolved.
pub fn cited(tab: &FeedTab, hover: &SurfaceHit) -> Option<u64> {
    let Some(Hit::Link(span)) = hover.hit.and_then(Hit::decode) else {
        return None;
    };
    let row = tab.row(hover.index).filter(|r| r.id.0 == hover.id)?;
    let RowBody::Text(block) = &*row.body else {
        return None;
    };
    match block.spans.get(span as usize)?.target.as_deref()? {
        LinkTarget::Shell {
            row: Some(call), ..
        } => Some(call.0),
        _ => None,
    }
}

/// The card of the call `call`, reusing `last` when it is that call's at
/// its revision.
pub fn card(tab: &FeedTab, call: u64, last: Option<&RefCard>) -> Option<RefCard> {
    let row = tab.row(tab.index_of(call)?)?;
    if let Some(last) = last.filter(|c| c.row == call && c.rev == row.rev) {
        return Some(last.clone());
    }
    let RowBody::Tool(tool) = &*row.body else {
        return None;
    };
    let ended = match (&tool.reason, tool.process) {
        (Some(reason), _) => reason.to_string(),
        (None, Some(process)) => process.label().into_owned(),
        (None, None) => String::new(),
    };
    let status = match (ended.is_empty(), tool.duration_ms) {
        (false, Some(ms)) => format!("{ended} in {}", fmt::duration(ms)),
        (true, Some(ms)) => fmt::duration(ms),
        (_, None) => ended,
    };
    Some(RefCard {
        row: call,
        rev: row.rev,
        command: format!("$ {}", tool.hint).into(),
        status: status.into(),
    })
}

/// Declares the card under the pointer.
pub fn show(ui: &mut Ui, styles: &Styles, card: &RefCard) {
    let Some(pointer) = ui.input().pointer else {
        return;
    };
    let popup = Popup::MENU;
    let style = popup
        .panel()
        .size(
            Sizing::Fit {
                min: 0.0,
                max: WIDTH,
            },
            Sizing::FIT,
        )
        .gap(crate::theme::space::S4)
        .padding(ev_ui::Edges::all(crate::theme::space::S8))
        .align(Align::Start, Align::Start);
    let at = Point::new(pointer.x + OFFSET.0, pointer.y + OFFSET.1);
    ui.floating(Id::new("ref-card"), Anchor::Point(at), &style, |ui| {
        ui.label(Id::new("command"), &card.command, &styles.mono, true);
        if !card.status.is_empty() {
            ui.label(Id::new("status"), &card.status, &styles.caption, true);
        }
    });
}
