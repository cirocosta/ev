//! Explicit metadata updates from a native turn.
use crate::{AppendClass, AtomicBool, Ordering, Result, Session, SessionError, json, lock};
use ev_protocol::{MetaChange, model::ToolCall};
use ev_tools::{ToolResult, sessions};
use sha2::{Digest as _, Sha256};

mod delegated;

impl Session {
    pub(super) fn session_update(
        &self,
        call: &ToolCall,
        through: u64,
        cancel: &AtomicBool,
    ) -> Result<()> {
        use crate::runtime::tool_message;
        let update = match sessions::parse_update(&call.arguments) {
            Ok(update) => update,
            Err(error) => return self.record(tool_message(call, ToolResult::failure(error))),
        };
        if let Some(edits) = update.edits {
            let result = self.delegated_metadata(call, &edits, cancel);
            return self.record(tool_message(call, result));
        }
        let request = format!(
            "{:x}",
            Sha256::digest(format!("session_update/{}/{}", self.id(), call.id))
        );
        let proposal = serde_json::to_vec(&(&update.title, &update.summary))?;
        let change = MetaChange {
            title: update.title,
            description: update.summary,
            request: request[..32].into(),
            proposal: format!("{:x}", Sha256::digest(proposal)),
            session_authored: true,
            ..MetaChange::default()
        };
        let message = match self.apply_session_update(call, through, cancel, &change) {
            Ok(Some(seq)) => tool_message(call, ToolResult::text(json!({"seq":seq}).to_string())),
            Ok(None) => {
                let mut message = tool_message(call, ToolResult::text("{\"unchanged\":true}"));
                message["session_update_noop"] =
                    json!({"request":change.request,"proposal":change.proposal});
                message
            }
            Err(error) => tool_message(call, ToolResult::failure(error)),
        };
        self.record(message)
    }

    fn apply_session_update(
        &self,
        call: &ToolCall,
        through: u64,
        cancel: &AtomicBool,
        change: &MetaChange,
    ) -> Result<Option<u64>> {
        let mut confirmed = false;
        loop {
            let mut owner = lock(&self.inner);
            if owner.state.turn.is_none()
                || !owner
                    .cancel
                    .as_deref()
                    .is_some_and(|current| std::ptr::eq(current, cancel))
                || cancel.load(Ordering::Acquire)
                || crate::runtime::steering(&owner)
            {
                return Err(SessionError::conflict(
                    "the owning turn was interrupted or steered",
                ));
            }
            let view = &owner.state.view;
            if let Some(reason) = crate::runtime::refuses(&view.session.settings) {
                return Err(SessionError::conflict(reason));
            }
            if let Some(done) = view.meta_requests.get(&change.request) {
                if !done.same_content(change) {
                    return Err(SessionError::conflict(
                        "metadata request identity belongs to different content",
                    ));
                }
                return Ok(Some(done.seq));
            }
            // an identical update records only its normal tool result, not metadata.
            if let Some(proposal) = owner.state.session_update_noop(&change.request) {
                if proposal != change.proposal {
                    return Err(SessionError::conflict(
                        "metadata request identity belongs to different content",
                    ));
                }
                return Ok(None);
            }
            let meta = &view.meta;
            if (change.title.is_some() && meta.title_revision > through)
                || (change.description.is_some() && meta.description_revision > through)
            {
                return Err(SessionError::conflict(
                    "session metadata changed while this update was pending",
                ));
            }
            let old_title = meta.title.as_ref().map(|edit| edit.text.as_str());
            let old_summary = meta.description.as_ref().map(|edit| edit.text.as_str());
            let new_title = change
                .title
                .as_deref()
                .filter(|text| Some(*text) != old_title);
            let new_summary = change
                .description
                .as_deref()
                .filter(|text| Some(*text) != old_summary);
            if new_title.is_none() && new_summary.is_none() {
                return Ok(None);
            }
            if !confirmed
                && !meta.title_session_authored
                && let (Some(old), Some(new)) = (old_title, new_title)
            {
                let mut effect =
                    format!("Replace the session's human-set title\nFrom: {old:?}\nTo: {new:?}");
                if let Some(summary) = new_summary {
                    use std::fmt::Write as _;
                    let _ = write!(effect, "\nAlso save this session summary:\n{summary}");
                }
                drop(owner);
                self.approve_with(call, &effect, true, cancel)?
                    .map_err(SessionError::conflict)?;
                confirmed = true;
                continue;
            }
            let author = &view.session.id;
            Self::admit_action(&owner, author)?;
            let edit = MetaChange {
                title: new_title.map(str::to_owned),
                description: new_summary.map(str::to_owned),
                client: author.clone(),
                request: change.request.clone(),
                proposal: change.proposal.clone(),
                session_authored: true,
                delegated: None,
            };
            self.append(
                &mut owner,
                "meta",
                "meta",
                serde_json::to_value(edit)?,
                AppendClass::Normal,
            )?;
            return Ok(Some(owner.state.last_seq));
        }
    }
}
