//! Exact owner Manager seam for one approved session. No listener or grants.
mod projection;

pub(crate) use projection::{Approval, Error as ProjectionError, Projector};

use crate::{Attached, Manager};

#[derive(Debug)]
pub(crate) enum CaptureError {
    Owner,
    Scope,
    Source,
    Limit,
}

impl From<ProjectionError> for CaptureError {
    fn from(error: ProjectionError) -> Self {
        match error {
            ProjectionError::Scope => Self::Scope,
            ProjectionError::Source => Self::Source,
            ProjectionError::Limit => Self::Limit,
        }
    }
}

/// Retains the cut's passive receiver/watch so the caller can start reading
/// post-cut records without the gap between independent snapshot and follow
/// requests. Never return the owner attachment to a transport responder.
pub(crate) struct Capture<'a> {
    pub(crate) snapshot: Vec<u8>,
    projector: Projector<'a>,
    attached: Attached,
}

pub(crate) fn capture<'a>(
    manager: &Manager,
    approval: &'a Approval,
) -> Result<Capture<'a>, CaptureError> {
    let mut attached = manager
        .attach(approval.session(), 0)
        .map_err(|_| CaptureError::Owner)?;
    let mut projector = Projector::new(approval);
    let cut = match &mut attached {
        Attached::Live(sub) => {
            for line in std::mem::take(&mut sub.replay) {
                projector.line(&line)?;
            }
            sub.next
        }
        Attached::Dormant(dormant) => {
            for line in std::mem::take(&mut dormant.replay).split(|b| *b == b'\n') {
                if !line.is_empty() {
                    projector.line(line)?;
                }
            }
            dormant.next
        }
    };
    if projector.cut() != cut {
        return Err(ProjectionError::Source.into());
    }
    let snapshot = projector.snapshot()?;
    Ok(Capture {
        snapshot,
        projector,
        attached,
    })
}

impl Capture<'_> {
    #[cfg(test)]
    pub(crate) fn test_cut(&self) -> u64 {
        self.projector.cut()
    }

    #[cfg(test)]
    pub(crate) fn test_dormant_wakes(&self) -> bool {
        let Attached::Dormant(dormant) = &self.attached else {
            return false;
        };
        dormant
            .changed
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn test_snapshot(&self) -> Result<Vec<u8>, std::io::Error> {
        self.projector
            .snapshot()
            .map_err(|_| std::io::Error::other("owner projection failed"))
    }

    /// Test-only witness using the actual post-cut owner subscription.
    #[cfg(test)]
    pub(crate) fn test_next_durable(&mut self) -> bool {
        let Attached::Live(sub) = &self.attached else {
            return false;
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let Ok(published) = sub.receiver.recv_deadline(until) else {
                return false;
            };
            if published["seq"].as_u64().unwrap_or(0) > 0 {
                return self.projector.event(&published.event).is_ok();
            }
        }
    }
}
