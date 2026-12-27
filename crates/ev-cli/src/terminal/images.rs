//! A clipboard image belongs to the local draft until a guarded submit.
use std::sync::{Arc, Weak};

use ev_protocol::Attachment;

use super::{Failure, Lane, Reconnect, Recovery, Ui, Update};
use crate::{Error, Result};

#[derive(Default)]
pub(super) struct Images {
    pending: Option<Arc<()>>,
    failed: bool,
    pub(super) deferred_ack: Option<String>,
}

impl Images {
    pub fn blocked(&self) -> bool {
        self.pending.is_some() || self.failed
    }

    fn remove_notice(&mut self) -> bool {
        self.pending.take().is_some() || std::mem::take(&mut self.failed)
    }

    pub fn label(&self, count: usize) -> Option<String> {
        if count == 0 && !self.blocked() {
            return None;
        }
        let noun = if count == 1 { "image" } else { "images" };
        let state = if self.pending.is_some() {
            " · pasting…"
        } else if self.failed {
            " · paste failed"
        } else {
            ""
        };
        Some(format!("{count} {noun}{state}"))
    }
}

impl Ui<'_> {
    pub(super) fn has_images(&self) -> bool {
        !self.draft.attachments.is_empty() || self.images.blocked()
    }

    pub(super) fn clear_session_images(&mut self) -> Result<()> {
        if self.has_images()
            || self
                .edits
                .values()
                .any(|draft| !draft.attachments.is_empty())
        {
            self.print("ev: screenshots were not carried over; paste them again in this session")?;
            self.images = Images::default();
            self.draft.attachments.clear();
            for draft in self.edits.values_mut() {
                draft.attachments.clear();
            }
        }
        Ok(())
    }

    pub(super) fn paste_image(&mut self) -> Result<()> {
        if self.passive || self.transition || !self.live || self.reconnect != Reconnect::None {
            return self.print("ev: wait for a live session before pasting an image");
        }
        if self.images.pending.is_some() {
            return Ok(());
        }
        if self.draft.attachments.len() >= 8 {
            return self.print("ev: at most 8 images fit in a message");
        }
        let guard = match self.input_guard(None) {
            Ok(guard) => guard,
            Err(error) => return self.print(&format!("ev: cannot paste image: {error}")),
        };
        // Capture this paste, not whatever is on the clipboard when the lane runs.
        let pixels = match clipboard() {
            Ok(pixels) => pixels,
            Err(error) => {
                self.images.failed = true;
                self.planning_send = None;
                return self.print(&format!(
                    "ev: image not attached: {error}. Ctrl-V retries; Alt-V removes"
                ));
            }
        };
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        let report = self.reporter();
        let fence = self.setup_fence();
        if self
            .schedule(Lane::Normal, Failure::Report, move |client, id| {
                let result = (|| {
                    if weak.strong_count() == 0 {
                        return Err(Error::Message("paste cancelled".into()));
                    }
                    let prepared = ev_raster::prepare::prepare_rgba(pixels.0, pixels.1, pixels.2)
                        .map_err(Error::Message)?;
                    fence.check()?;
                    if weak.strong_count() == 0 {
                        return Err(Error::Message("paste cancelled".into()));
                    }
                    let mut attachment = client.upload_guarded(
                        &id,
                        &guard,
                        prepared.mime,
                        &prepared.bytes,
                        &mut |_| {},
                    )?;
                    attachment.name = if attachment.mime == "image/png" {
                        "Screenshot.png"
                    } else {
                        "Screenshot.jpg"
                    }
                    .into();
                    Ok(attachment)
                })();
                report(Update::ImagePasted(weak, result));
                Ok(None)
            })
            .is_err()
        {
            return self.print("ev: request queue is full; image not pasted");
        }
        self.begin_image_paste(ticket);
        Ok(())
    }

    fn image_draft_changed(&mut self) {
        // an old input acknowledgement owns only an unedited recovery.
        self.draft.recovery = None;
        self.images.deferred_ack = None;
        self.planning_send = None;
        self.painted_prompt.draft_changed();
    }

    fn begin_image_paste(&mut self, ticket: Arc<()>) {
        self.images.pending = Some(ticket);
        self.images.failed = false;
        self.planning_send = None;
        self.painted_prompt.draft_changed();
    }

    pub(super) fn remove_draft_image(&mut self) {
        if self.images.remove_notice() {
            if let Some(accepted) = self.images.deferred_ack.take() {
                self.settle_recovery(
                    |source| matches!(source, Recovery::Input(id) if id == &accepted),
                    true,
                );
            }
            self.painted_prompt.draft_changed();
        } else if self.draft.attachments.pop().is_some() {
            self.image_draft_changed();
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_pending_paste(&mut self) -> Weak<()> {
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        self.begin_image_paste(ticket);
        weak
    }

    pub(super) fn image_pasted(
        &mut self,
        ticket: &Weak<()>,
        result: Result<Attachment>,
    ) -> Result<()> {
        if self
            .images
            .pending
            .as_ref()
            .is_none_or(|pending| !ticket.ptr_eq(&Arc::downgrade(pending)))
        {
            return Ok(());
        }
        self.images.pending = None;
        match result {
            Ok(attachment) => {
                self.draft.attachments.push(attachment);
                self.image_draft_changed();
            }
            Err(error) => {
                self.images.failed = true;
                self.print(&format!(
                    "ev: image not attached: {error}. Ctrl-V retries; Alt-V removes"
                ))?;
            }
        }
        Ok(())
    }
}

fn clipboard() -> Result<(u32, u32, Vec<u8>)> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| Error::Message(e.to_string()))?;
    let pixels = clipboard
        .get_image()
        .map_err(|e| Error::Message(e.to_string()))?;
    let width = u32::try_from(pixels.width)
        .map_err(|_| Error::Message("image width is out of range".into()))?;
    let height = u32::try_from(pixels.height)
        .map_err(|_| Error::Message("image height is out of range".into()))?;
    if pixels.bytes.len() > 64 << 20 {
        return Err(Error::Message("clipboard image exceeds 64 MiB".into()));
    }
    Ok((width, height, pixels.bytes.into_owned()))
}
