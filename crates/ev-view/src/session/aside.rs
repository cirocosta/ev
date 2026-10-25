//! Compatibility for recorded tool-free sessions and saved creation records.
use super::SessionView;
use crate::theme;
use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Attempt {
    pub target: String,
    pub input: String,
    pub seq: u64,
    pub question: String,
}

pub(super) struct Aside {
    pub attempt: Attempt,
}

impl SessionView {
    pub(super) fn mutation_barrier(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<std::sync::mpsc::Receiver<Result<(), String>>> {
        if !self.presentation.managed {
            return None;
        }
        let (send, receive) = std::sync::mpsc::channel();
        cx.emit(super::PersistMutation(send));
        Some(receive)
    }

    pub(crate) fn is_recorded_aside(&self) -> bool {
        self.transcript.state.session.aside.is_some()
    }

    pub(crate) fn restore_aside_attempt(&mut self, attempt: Attempt) {
        self.aside = Some(Aside { attempt });
    }

    pub(super) fn aside_card(&self, _: &Entity<Self>, _: &mut Context<Self>) -> Option<AnyElement> {
        if self.aside.is_none() && self.aside_attempts.is_empty() {
            return None;
        }
        Some(div().mx_2().mb_2().p_3().text_sm().text_color(theme::muted())
            .child("Legacy aside creation records retained. New asides are no longer created. Check session history for these target IDs; nothing is retried or converted automatically.")
            .children(self.aside.iter().map(|aside| &aside.attempt).chain(self.aside_attempts.iter())
                .map(|attempt| div().mt_2().child(format!("{}: {}", attempt.target, attempt.question))))
            .into_any_element())
    }
}
