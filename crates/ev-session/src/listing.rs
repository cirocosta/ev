//! Manager entry points for passive session listings and catalog maintenance.

use crate::{Manager, Result, catalog, validate_id};
use serde_json::Value;
use std::{sync::Arc, time::Instant};

impl Manager {
    /// A number that changes after anything `list` shows of a loaded
    /// session, or which sessions are loaded, may have changed. Changes
    /// to journal files made outside this manager do not move it.
    pub fn listing_generation(&self) -> u64 {
        self.catalog.listing_generation()
    }

    pub(super) fn catalog_changed(&self, id: &str) {
        let id = catalog::SessionId::parse(id).expect("published session id");
        self.catalog.changed(id);
    }
    /// Describe one session without loading or repairing it.
    ///
    /// Unlike [`Self::listed`], this reports a damaged journal as an error.
    pub fn describe(&self, id: &str) -> Result<Value> {
        validate_id(id)?;
        Ok(Arc::unwrap_or_clone(self.catalog.describe(id)?))
    }
    /// Session `id`'s entry of the listing, without listing the others.
    /// Unlike [`Self::describe`], a damaged journal answers the row the
    /// listing keeps for it.
    pub fn listed(&self, id: &str) -> Result<Arc<Value>> {
        validate_id(id)?;
        Ok(self.catalog.listed(id)?)
    }

    /// List session summaries without loading or repairing dormant sessions.
    ///
    /// A row is for discovery, not authority to run a command against the
    /// session. A damaged journal can appear as a placeholder row.
    pub fn list(&self) -> Result<Vec<Value>> {
        Ok(self.catalog.list()?)
    }
    /// The listing as `list` gives it, with each summary shared: one that
    /// did not change since the last listing is the same allocation.
    pub fn list_shared(&self) -> Result<Vec<Arc<Value>>> {
        Ok(self.catalog.list_shared()?.iter().cloned().collect())
    }
    /// Legacy discovery keeps its pre-catalog visibility and ordering.
    pub fn list_legacy_shared(&self) -> Result<Vec<Arc<Value>>> {
        Ok(self.catalog.list_legacy_shared()?)
    }
    /// Read the legacy listing and its earliest journal or directory recheck.
    /// A derived response must not be cached past this deadline.
    pub fn legacy_listing_at(&self, started: Instant) -> Result<(Vec<Arc<Value>>, Instant)> {
        Ok(self.catalog.legacy_at(started)?)
    }
    /// The listing as `list` gives it, built without the summaries the
    /// last one shared: what a shared listing must equal, for checks.
    pub fn list_fresh(&self) -> Result<Vec<Value>> {
        Ok(self
            .catalog
            .list_fresh()?
            .iter()
            .map(|row| (**row).clone())
            .collect())
    }
    pub(super) fn retire_catalog_row(
        &self,
        id: &str,
        row: Option<(catalog::FileKey, Option<Value>)>,
    ) {
        let id = catalog::SessionId::parse(id).expect("published session id");
        if let Some((key, entry)) = row {
            self.catalog.retired(id, key, entry);
        } else {
            self.catalog.changed(id);
        }
    }

    pub(super) fn flush_catalog(&self) {
        if let Err(error) = self.catalog.flush() {
            eprintln!("ev: saving the session catalog: {error}");
        }
    }
}
