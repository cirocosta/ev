//! Visit each distinct set of session labels once when building the menu.

use std::collections::BTreeMap;
use std::sync::Arc;

use ev_protocol::session_labels::Label;
use rustc_hash::FxHashMap;

use super::Summary;

// Unknown and explicitly empty sets both contribute nothing to the menu.
// The sidebar filter still distinguishes them.
fn nonempty(summary: &Summary) -> Option<&Arc<[Label]>> {
    summary
        .extra
        .as_ref()?
        .organization_labels
        .as_ref()
        .filter(|set| !set.is_empty())
}

#[derive(Default)]
pub(super) struct Choices {
    // Count by value, even when a fresh listing allocates new slices.
    counts: FxHashMap<Arc<[Label]>, usize>,
    snap: Option<Arc<[Label]>>,
}

impl Choices {
    pub(super) fn replace(&mut self, old: Option<&Summary>, new: Option<&Summary>) {
        let old = old.and_then(nonempty);
        let new = new.and_then(nonempty);
        if old == new {
            return;
        }
        if let Some(set) = old {
            let count = self.counts.get_mut(set).expect("listed labels");
            *count -= 1;
            if *count == 0 {
                self.counts.remove(set);
                self.snap = None;
            }
        }
        if let Some(set) = new {
            let count = self.counts.entry(Arc::clone(set)).or_default();
            if *count == 0 {
                self.snap = None;
            }
            *count += 1;
        }
    }

    pub(super) fn snapshot(&mut self) -> Arc<[Label]> {
        Arc::clone(self.snap.get_or_insert_with(|| {
            let mut choices = BTreeMap::new();
            for label in self.counts.keys().flat_map(|set| set.iter()) {
                choices
                    .entry(label.id.as_str())
                    .and_modify(|kept: &mut &Label| {
                        // A server without the project lists its ID.
                        if (label.unnamed_project().is_some(), &label.name)
                            < (kept.unnamed_project().is_some(), &kept.name)
                        {
                            *kept = label;
                        }
                    })
                    .or_insert(label);
            }
            choices.into_values().cloned().collect()
        }))
    }
}
