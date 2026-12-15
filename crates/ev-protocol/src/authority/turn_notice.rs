use super::{AuthoritativeState, ReplayTarget, model};

impl AuthoritativeState {
    /// The boundary a newly starting turn must deliver, derived from the journal.
    pub fn turn_notice(&self) -> String {
        let settings = &self.view.session.settings;
        let mut changes = Vec::new();
        if let Some(origin) = &self.pending_fork {
            changes.push(format!("fork from {} - {:?}", origin.session, origin.title));
        }
        for (name, old, new) in [
            ("provider", &self.turn_settings.provider, &settings.provider),
            ("model", &self.turn_settings.model, &settings.model),
            (
                "configured effort",
                &self.turn_settings.effort,
                &settings.effort,
            ),
        ] {
            if old != new {
                changes.push(format!("{name}: {} -> {}", shown(old), shown(new)));
            }
        }
        if changes.is_empty() {
            return String::new();
        }
        format!(
            "[harness turn boundary]\nSession {}: {}. Applies from this turn. Configured settings: provider {}, model {}, effort {}. These settings are captured for this turn; changes made while it runs apply to a later turn. Configured auto effort does not establish the provider's resolved effort.",
            self.view.session.id,
            changes.join("; "),
            shown(&settings.provider),
            shown(&settings.model),
            shown(&settings.effort),
        )
    }

    pub(super) fn retain_turn_notice(&mut self, start: &crate::TurnStart) {
        if self.turn_settings != self.view.session.settings {
            self.turn_settings = self.view.session.settings.clone();
        }
        self.pending_fork = None;
        // only explicit new records add messages: legacy compaction offsets stay valid.
        if !start.notice.is_empty() {
            self.latest_turn_notice = Some((self.message_records.len(), start.notice.clone()));
            self.push_synthetic(&model::Message {
                role: "user".into(),
                text: start.notice.clone(),
                ..Default::default()
            });
        }
    }

    /// A delivered boundary omitted by compaction, for instruction restoration.
    /// It stays outside the message list so compact offsets keep counting records.
    pub fn compacted_turn_notice(&self, target: ReplayTarget<'_>) -> Option<&str> {
        let (index, notice) = self.latest_turn_notice.as_ref()?;
        (*index < self.conversation_start(target)).then_some(notice.as_str())
    }
}

fn shown(value: &str) -> &str {
    if value.is_empty() {
        "(unspecified)"
    } else {
        value
    }
}
