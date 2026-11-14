//! A recognizer that follows a script, so tests drive the dictation loop
//! without a service or credentials.
use super::{Command, Control};
use crate::{Error, transcription::Audio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::mpsc;

#[derive(Clone, Default)]
pub struct Script {
    /// one preview per received frame, in order.
    pub(super) previews: Vec<&'static str>,
    /// the failure on the first frame after the previews run out.
    pub(super) error: Option<&'static str>,
    /// the final text, returned once the audio closes.
    pub(super) text: &'static str,
    /// a control command sent once this many frames have arrived.
    pub(super) command: Option<(usize, Command, Control)>,
    /// frames received so far.
    pub(super) frames: Arc<AtomicUsize>,
}
impl Script {
    pub(super) async fn run(
        self,
        mut audio: mpsc::Receiver<Audio>,
        cancel: &AtomicBool,
        mut preview: impl FnMut(String),
    ) -> Result<String, Error> {
        let mut previews = self.previews.iter();
        while audio.recv().await.is_some() {
            let frames = self.frames.fetch_add(1, Ordering::AcqRel) + 1;
            match (previews.next(), self.error) {
                (Some(text), _) => preview((*text).into()),
                (None, Some(error)) => return Err(error.into()),
                (None, None) => {}
            }
            if let Some((at, command, control)) = &self.command
                && frames == *at
            {
                control.send(*command);
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Err("dictation cancelled".into());
        }
        Ok(self.text.into())
    }
}
