//! Main-thread permission and response fencing for a native browser tab.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::BrowserError;

static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::mac) struct Ticket {
    pub grant: u64,
    pub document: u64,
    pub request: u64,
    pub visibility: u64,
    sequence: u64,
}

#[derive(Debug, Default)]
pub(super) struct Lease {
    grant: u64,
    document: Option<u64>,
    sequence: u64,
    pending: Option<Ticket>,
    observed: bool,
    visibility: u64,
}

impl Lease {
    pub(super) fn grant(&mut self) -> Result<(), BrowserError> {
        if self.document.is_none() {
            self.observed = false;
            self.visibility = 0;
            self.document = next_document();
            self.grant = self.document.unwrap_or_default();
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

    pub(super) fn permits_grant(&self, grant: u64) -> bool {
        self.permitted() && grant == self.grant
    }

    pub(super) fn visibility_matches(&self, visibility: u64) -> bool {
        self.visibility == visibility
    }

    pub(super) fn begin(
        &mut self,
        request: u64,
        target_document: Option<u64>,
    ) -> Result<Ticket, BrowserError> {
        let document = self.document.ok_or(BrowserError::Denied)?;
        if target_document.is_some_and(|target| target != document || !self.observed) {
            return Err(BrowserError::Stale);
        }
        if self.pending.is_some() {
            return Err(BrowserError::Busy);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(BrowserError::Denied)?;
        let ticket = Ticket {
            grant: self.grant,
            document,
            request,
            visibility: self.visibility,
            sequence: self.sequence,
        };
        self.pending = Some(ticket);
        Ok(ticket)
    }

    pub(super) fn finish(&mut self, ticket: Ticket) -> bool {
        if self.pending_matches(ticket) {
            self.pending = None;
            true
        } else {
            false
        }
    }

    pub(super) fn pending_matches(&self, ticket: Ticket) -> bool {
        self.pending == Some(ticket) && self.document == Some(ticket.document)
    }

    pub(super) fn observed(&mut self) {
        self.observed = true;
    }

    pub(super) fn navigated(&mut self, ticket: Option<Ticket>) -> Option<Ticket> {
        self.document?;
        let current = ticket.filter(|ticket| self.pending_matches(*ticket));
        self.pending = None;
        self.observed = false;
        self.document = next_document();
        let document = self.document?;
        current.map(|ticket| Ticket { document, ..ticket })
    }

    pub(super) fn suspend(&mut self) -> Option<Ticket> {
        if !self.permitted() {
            return None;
        }
        let Some(next) = self.visibility.checked_add(1) else {
            self.revoke();
            return None;
        };
        self.visibility = next;
        self.pending.take()
    }
}

fn next_document() -> Option<u64> {
    NEXT_DOCUMENT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_fences_the_old_reply_and_reference_after_return() {
        let mut lease = Lease::default();
        assert_eq!(lease.begin(1, None), Err(BrowserError::Denied));
        lease.grant().unwrap();
        let old = lease.begin(1, None).unwrap();
        assert_eq!(lease.begin(2, None), Err(BrowserError::Busy));

        lease.revoke();
        assert!(!lease.pending_matches(old));
        lease.grant().unwrap();
        assert_eq!(lease.begin(2, Some(old.document)), Err(BrowserError::Stale));
        let current = lease.begin(2, None).unwrap();
        assert!(!lease.finish(old));
        assert!(lease.finish(current));
        assert!(!lease.finish(current));
        assert_eq!(
            lease.begin(3, Some(current.document)),
            Err(BrowserError::Stale)
        );
        lease.observed();
        assert!(lease.begin(3, Some(current.document)).is_ok());
    }

    #[test]
    fn hiding_preserves_the_lease_and_retires_in_flight_or_queued_replies() {
        let mut lease = Lease::default();
        lease.grant().unwrap();
        let queued = lease.begin(1, None).unwrap();
        assert!(lease.finish(queued));
        assert!(lease.visibility_matches(queued.visibility));

        let in_flight = lease.begin(2, None).unwrap();
        assert_eq!(lease.suspend(), Some(in_flight));
        assert!(!lease.finish(in_flight));
        assert!(!lease.visibility_matches(queued.visibility));
        assert!(lease.permits_document(queued.document));
        let resumed = lease.begin(3, None).unwrap();
        assert!(lease.visibility_matches(resumed.visibility));
    }

    #[test]
    fn navigation_fences_observations_without_revoking_the_current_grant() {
        let mut lease = Lease::default();
        lease.grant().unwrap();
        lease.observed();
        let before = lease.begin(1, lease.document).unwrap();
        let after = lease.navigated(Some(before)).unwrap();
        assert_eq!(after.grant, before.grant);
        assert!(after.document > before.document);
        assert!(lease.permits_grant(before.grant));
        assert!(!lease.permits_document(before.document));
        assert_eq!(
            lease.begin(2, Some(after.document)),
            Err(BrowserError::Stale)
        );

        lease.observed();
        let hidden = lease.begin(2, Some(after.document)).unwrap();
        assert_eq!(lease.suspend(), Some(hidden));
        assert_eq!(lease.navigated(Some(hidden)), None);
        assert!(lease.permits_grant(hidden.grant));
        assert!(!lease.visibility_matches(hidden.visibility));
        assert!(!lease.permits_document(hidden.document));

        lease.revoke();
        lease.grant().unwrap();
        assert!(!lease.permits_grant(hidden.grant));
    }
}
