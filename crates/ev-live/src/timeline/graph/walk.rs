//! Cancellation counts visited items, not elapsed time or synchronous sort/drop.

use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) struct Cancelled;
pub(super) type Result<T> = std::result::Result<T, Cancelled>;

pub(super) struct Walk<'a> {
    cancel: Option<&'a CancellationToken>,
    visited: u64,
    #[cfg(feature = "probe")]
    pub(super) probe: Option<&'a super::GraphProbe>,
}

impl<'a> Walk<'a> {
    pub(super) fn new(cancel: Option<&'a CancellationToken>) -> Self {
        Self {
            cancel,
            visited: 0,
            #[cfg(feature = "probe")]
            probe: None,
        }
    }
    pub(super) fn check(&self) -> Result<()> {
        if self.cancel.is_some_and(CancellationToken::is_cancelled) {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }
    pub(super) fn visit(&mut self) -> Result<()> {
        self.visited += 1;
        if self.visited.is_multiple_of(128) {
            #[cfg(feature = "probe")]
            if let (Some(probe), Some(cancel)) = (self.probe, self.cancel) {
                probe.update(|w| w.visited += 128);
                probe.section(super::GraphPhase::Walk, cancel);
            }
            self.check()?;
        }
        Ok(())
    }
    pub(super) fn sort(&self) -> Result<()> {
        self.check()?;
        #[cfg(feature = "probe")]
        if let (Some(probe), Some(cancel)) = (self.probe, self.cancel) {
            probe.section(super::GraphPhase::Sort, cancel);
        }
        Ok(())
    }
}
