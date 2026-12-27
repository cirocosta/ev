//! root pending-row identities captured only while their items derive.

use ev_protocol::{Item, Question, State};

use super::RowId;

struct Candidate<T> {
    value: T,
    at: (usize, usize),
    row: RowId,
}

#[derive(Default)]
pub(super) struct WaitRows {
    question: Option<Candidate<Question>>,
}

fn record<T: Clone + PartialEq>(
    slot: &mut Option<Candidate<T>>,
    value: &T,
    at: (usize, usize),
    row: RowId,
) {
    // an older turn may rebuild after a newer equal pending object.
    if slot
        .as_ref()
        .is_none_or(|old| old.value != *value || old.at <= at)
    {
        *slot = Some(Candidate {
            value: value.clone(),
            at,
            row,
        });
    }
}

fn target<T: PartialEq>(slot: Option<&Candidate<T>>, pending: Option<&T>) -> Option<RowId> {
    slot.filter(|candidate| Some(&candidate.value) == pending)
        .map(|c| c.row)
}

impl WaitRows {
    pub(super) fn record(&mut self, state: &State, item: &Item, at: (usize, usize), row: RowId) {
        if self.question.as_ref().is_some_and(|old| old.at == at) {
            self.question = None;
        }
        match item {
            Item::Question {
                question,
                answer: None,
                ..
            } if state.question.as_ref() == Some(question) => {
                record(&mut self.question, question, at, row);
            }
            _ => {}
        }
    }

    pub(super) fn clear_entry(&mut self, entry: usize) {
        if self.question.as_ref().is_some_and(|c| c.at.0 == entry) {
            self.question = None;
        }
    }

    pub(super) fn truncate(&mut self, entry: usize) {
        if self.question.as_ref().is_some_and(|c| c.at.0 >= entry) {
            self.question = None;
        }
    }

    /// called after derivation; matching an id or call alone is insufficient.
    pub(super) fn targets(&self, state: &State) -> Option<RowId> {
        target(self.question.as_ref(), state.question.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Query;

    #[test]
    fn changed_pending_protocol_objects_never_reuse_the_old_row() {
        let question = Question {
            id: "q".into(),
            call_id: "call".into(),
            questions: vec![Query {
                question: "Where?".into(),
                ..Query::default()
            }],
        };
        let mut state = State::default();
        state.question = Some(question.clone());
        let mut waits = WaitRows::default();
        record(&mut waits.question, &question, (0, 1), RowId(12));
        assert_eq!(waits.targets(&state), Some(RowId(12)));
        // ids and call ids stay equal while other protocol fields change.
        state.question.as_mut().expect("question").questions[0].hint = "new hint".into();
        assert_eq!(waits.targets(&state), None);
    }

    #[test]
    fn older_rebuilt_items_cannot_steal_a_newer_equal_pending_object() {
        let question = Question {
            id: "same".into(),
            ..Question::default()
        };
        let mut slot = None;
        record(&mut slot, &question, (2, 3), RowId(20));
        record(&mut slot, &question, (0, 4), RowId(10));
        assert_eq!(target(slot.as_ref(), Some(&question)), Some(RowId(20)));
    }
}
