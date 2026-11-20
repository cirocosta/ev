//! Main-thread permission and response fencing for a native browser tab.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::BrowserError;

static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Ticket {
    pub document: u64,
    sequence: u64,
}

#[derive(Debug, Default)]
pub(super) struct Lease {
    document: Option<u64>,
    sequence: u64,
    pending: Option<Ticket>,
    observed: bool,
}

impl Lease {
    pub(super) fn grant(&mut self) -> Result<(), BrowserError> {
        if self.document.is_none() {
            self.observed = false;
            self.document = NEXT_DOCUMENT
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .ok();
        }
        self.document.ok_or(BrowserError::Denied).map(|_| ())
    }

    pub(super) fn revoke(&mut self) {
        self.document = None;
        self.pending = None;
        self.observed = false;
    }

    pub(super) fn permitted(&self) -> bool {
        self.document.is_some()
    }

    pub(super) fn permits_document(&self, document: u64) -> bool {
        self.document == Some(document)
    }

    pub(super) fn begin(&mut self, target_document: Option<u64>) -> Result<Ticket, BrowserError> {
        let document = self.document.ok_or(BrowserError::Denied)?;
        if target_document.is_some_and(|target| target != document || !self.observed) {
            return Err(BrowserError::Stale);
        }
        if self.pending.is_some() {
            return Err(BrowserError::Busy);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(BrowserError::Denied)?;
        let ticket = Ticket {
            document,
            sequence: self.sequence,
        };
        self.pending = Some(ticket);
        Ok(ticket)
    }

    pub(super) fn finish(&mut self, ticket: Ticket) -> bool {
        if self.pending == Some(ticket) && self.document == Some(ticket.document) {
            self.pending = None;
            true
        } else {
            false
        }
    }

    pub(super) fn observed(&mut self) {
        self.observed = true;
    }

    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_fences_the_old_reply_and_reference_after_return() {
        let mut lease = Lease::default();
        assert_eq!(lease.begin(None), Err(BrowserError::Denied));
        lease.grant().unwrap();
        let old = lease.begin(None).unwrap();
        assert_eq!(lease.begin(None), Err(BrowserError::Busy));

        lease.revoke();
        lease.grant().unwrap();
        assert_eq!(lease.begin(Some(old.document)), Err(BrowserError::Stale));
        let current = lease.begin(None).unwrap();
        assert!(!lease.finish(old));
        assert!(lease.finish(current));
        assert!(!lease.finish(current));
        assert_eq!(
            lease.begin(Some(current.document)),
            Err(BrowserError::Stale)
        );
        lease.observed();
        assert!(lease.begin(Some(current.document)).is_ok());
    }
}
