//! Admit session metadata edits and return durable receipts.

use crate::{AppendClass, MetaChange, MetaExpect, Result, Session, SessionError, TitleEdit, lock};

impl Session {
    pub fn set_meta(&self, client: &str, change: MetaChange) -> Result<()> {
        self.set_meta_if_title(client, change, None).map(drop)
    }
    /// Changes the metadata unless `expected` saw an older edit of a field
    /// it guards, and answers the log's length with any title receipt. A
    /// change under a recorded request answers that record's seq and
    /// receipt, even after a newer edit, so a retry never writes twice.
    pub fn set_meta_if_title(
        &self,
        client: &str,
        mut change: MetaChange,
        expected: Option<&MetaExpect>,
    ) -> Result<(u64, Option<TitleEdit>)> {
        if change.session_authored || change.delegated.is_some() || !change.proposal.is_empty() {
            return Err(SessionError::invalid(
                "metadata authorship is set by the owner",
            ));
        }
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        if !change.request.is_empty() && !ev_protocol::is_lower_hex(&change.request, 32) {
            return Err(SessionError::invalid(
                "request_id needs 32 lowercase hexadecimal characters",
            ));
        }
        if let Some(done) = owner.state.view.meta_requests.get(&change.request) {
            if !done.same_content(&change) {
                return Err(SessionError::conflict(
                    "meta request identity belongs to different content",
                ));
            }
            return Ok((done.seq, done.title_edit.clone()));
        }
        if let Some(expected) = expected {
            let meta = &owner.state.view.meta;
            if expected == &MetaExpect::default() {
                return Err(SessionError::invalid("expect needs a title or a revision"));
            }
            let stale = |revision: Option<u64>, current: u64, changes: bool| {
                changes && revision.is_some_and(|revision| revision != current)
            };
            if expected
                .title
                .as_ref()
                .is_some_and(|title| &meta.title != title)
                || stale(
                    expected.title_revision,
                    meta.title_revision,
                    change.title.is_some(),
                )
            {
                return Err(SessionError {
                    reason: Some("title_revision_mismatch"),
                    ..SessionError::conflict("session title changed; reload before saving")
                });
            }
            if stale(
                expected.description_revision,
                meta.description_revision,
                change.description.is_some(),
            ) {
                return Err(SessionError::conflict(
                    "session description changed; reload before saving",
                ));
            }
        }
        if change
            .title
            .as_ref()
            .is_some_and(|s| s.chars().count() > 200)
            || change
                .description
                .as_ref()
                .is_some_and(|s| s.len() > 16 << 10)
        {
            return Err(SessionError::invalid("session metadata is too long"));
        }
        client.clone_into(&mut change.client);
        let receipt = expected.is_some() || !change.request.is_empty();
        self.append(
            &mut owner,
            "meta",
            "meta",
            serde_json::to_value(&change)?,
            AppendClass::Normal,
        )?;
        let seq = owner.state.last_seq;
        let title = owner.state.view.meta.title.clone();
        Ok((
            seq,
            (receipt && change.title.is_some()).then_some(TitleEdit { seq, title }),
        ))
    }
}
