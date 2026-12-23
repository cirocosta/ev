use super::{Cow, Event, HashMap, HashSet, Input, ROLE_TOOL, STEER, State};
use crate::async_question::{
    Action, Card, Correlation, MAX_OUTSTANDING, Operation, Post, Receipt, Record, Status, TOOL,
    validate_answers, validate_questions,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Questions {
    cards: HashMap<String, Card>,
    posts: HashMap<String, HashMap<String, String>>,
    operations: HashMap<String, (Operation, u64)>,
    outstanding: HashSet<String>,
    attempts: HashMap<String, Correlation>,
    open_calls: HashSet<String>,
    legacy_lineage: Option<String>,
    /// The cards whose replies the open turn took.
    taken_in_turn: Vec<String>,
}

impl State {
    /// Durable branch identity, not the event stream's replay cursor epoch.
    pub fn async_lineage(&self) -> Option<&str> {
        self.session
            .incarnation
            .as_deref()
            .or(self.async_questions.legacy_lineage.as_deref())
    }

    pub fn async_card(&self, id: &str) -> Option<&Card> {
        self.async_questions.cards.get(id)
    }

    pub fn outstanding_questions(&self) -> impl Iterator<Item = &Card> {
        self.async_questions
            .outstanding
            .iter()
            .map(|id| &self.async_questions.cards[id])
    }

    /// The cards a person can reply to now, oldest first. One whose reply
    /// is on its way to a turn waits for nobody.
    pub fn waiting_questions(&self) -> Vec<&Card> {
        let mut cards: Vec<_> = self
            .outstanding_questions()
            .filter(|card| matches!(card.status, Status::Open | Status::DeliveryInterrupted))
            .collect();
        cards.sort_unstable_by_key(|card| card.seq);
        cards
    }

    pub fn async_post(&self, turn: &str, call: &str) -> Option<&Post> {
        let id = self.async_questions.posts.get(turn)?.get(call)?;
        Some(&self.async_questions.cards[id].post)
    }

    pub fn async_attempt(&self, id: &str) -> Option<&Correlation> {
        self.async_questions.attempts.get(id)
    }

    pub fn async_operation(&self, id: &str) -> Option<(&Operation, u64)> {
        self.async_questions
            .operations
            .get(id)
            .map(|(op, seq)| (op, *seq))
    }

    pub fn check_async_record(&self, record: &Record) -> Result<(), String> {
        if self.closed {
            return Err("the session is closed".into());
        }
        match record {
            Record::Posted(post) => {
                if self.session.parent.is_some()
                    || self.turn.as_deref() != Some(&post.turn)
                    || !self.async_questions.open_calls.contains(&post.call_id)
                    || !crate::async_question::valid_id(&post.id)
                    || self.async_card(&post.id).is_some()
                    || self.async_post(&post.turn, &post.call_id).is_some()
                {
                    return Err("post needs a new ID and an open root ask_async call".into());
                }
                if self.async_questions.outstanding.len() >= MAX_OUTSTANDING {
                    return Err("eight async question cards are already outstanding".into());
                }
                validate_questions(&post.questions).map_err(str::to_owned)
            }
            Record::Operation(op) => {
                if !crate::async_question::valid_id(&op.operation_id)
                    || self.async_operation(&op.operation_id).is_some()
                {
                    return Err("operation needs a new 32-hex ID".into());
                }
                let card = self
                    .async_card(&op.question)
                    .ok_or("unknown async question")?;
                match &op.action {
                    Action::Reply { answers } if card.status == Status::Open => {
                        validate_answers(&card.post.questions, answers)?;
                    }
                    Action::Resume { interrupted_input }
                        if card.status == Status::DeliveryInterrupted
                            && card.attempt.as_ref() == Some(interrupted_input) => {}
                    Action::Close
                        if matches!(card.status, Status::Open | Status::DeliveryInterrupted) => {}
                    _ => return Err("operation does not match the current question state".into()),
                }
                match (&op.action, &op.input) {
                    (Action::Close, None) => Ok(()),
                    (Action::Reply { .. } | Action::Resume { .. }, Some(id))
                        if crate::async_question::valid_id(id) && !self.seen(id) =>
                    {
                        Ok(())
                    }
                    _ => Err("delivery needs a new input ID; Close takes no input".into()),
                }
            }
            Record::Interrupted { input, reason } => {
                if !reason.is_empty()
                    && self.async_attempt(input).is_some()
                    && self.queue.iter().any(|item| item.id == *input)
                {
                    Ok(())
                } else {
                    Err("interruption needs a queued async reply".into())
                }
            }
        }
    }

    pub(super) fn apply_async_record(&mut self, e: &Event) -> Result<(), String> {
        let record = e
            .async_question
            .as_deref()
            .ok_or("missing async question record")?;
        self.check_async_record(record)?;
        match record {
            Record::Posted(post) => {
                let q = &mut self.async_questions;
                if self.session.incarnation.is_none() {
                    q.legacy_lineage.get_or_insert_with(|| post.id.clone());
                }
                q.posts
                    .entry(post.turn.clone())
                    .or_default()
                    .insert(post.call_id.clone(), post.id.clone());
                q.outstanding.insert(post.id.clone());
                q.cards.insert(
                    post.id.clone(),
                    Card {
                        seq: e.seq,
                        post: post.clone(),
                        status: Status::Open,
                        answer: None,
                        answers: None,
                        attempt: None,
                        delivery_uncertain: false,
                    },
                );
            }
            Record::Operation(op) => {
                if let Some(id) = &op.input {
                    let card = &self.async_questions.cards[&op.question];
                    let answers = match &op.action {
                        Action::Reply { answers } => answers,
                        _ => card.answers.as_ref().expect("interrupted answer"),
                    };
                    let text = answer_text(&card.post, answers);
                    let origin = match &op.action {
                        Action::Reply { .. } => op.origin.as_deref(),
                        Action::Resume { .. } => card
                            .answer
                            .as_ref()
                            .and_then(|answer| self.async_operation(&answer.operation_id))
                            .and_then(|(reply, _)| reply.origin.as_deref()),
                        Action::Close => None,
                    }
                    .unwrap_or_default()
                    .to_owned();
                    self.apply_input(
                        e.seq,
                        Some(Cow::Owned(Input {
                            id: id.clone(),
                            text,
                            from: origin,
                            // the running turn takes it at its next step;
                            // with none running it starts one
                            mode: STEER.into(),
                            ..Input::default()
                        })),
                    )?;
                    let q = &mut self.async_questions;
                    let card = q.cards.get_mut(&op.question).expect("validated question");
                    if let Action::Reply { answers } = &op.action {
                        card.answers = Some(answers.clone());
                        card.answer = Some(op.receipt(e.seq));
                    }
                    let answer: &Receipt = card.answer.as_ref().expect("accepted answer");
                    q.attempts.insert(
                        id.clone(),
                        Correlation {
                            question: op.question.clone(),
                            answer: answer.operation_id.clone(),
                        },
                    );
                    card.attempt = Some(id.clone());
                    card.status = Status::ReplyQueued;
                } else {
                    self.set_async_status(&op.question, Status::Closed);
                }
                self.async_questions
                    .operations
                    .insert(op.operation_id.clone(), (op.clone(), e.seq));
            }
            Record::Interrupted { input, .. } => {
                self.finish_async_attempt(input, Status::DeliveryInterrupted);
                self.dequeue(input, |_| super::InputState::Discarded {
                    resolved_seq: e.seq,
                });
            }
        }
        Ok(())
    }

    pub(super) fn finish_async_attempt(&mut self, input: &str, status: Status) {
        if let Some(correlation) = self.async_attempt(input) {
            let question = correlation.question.clone();
            self.set_async_status(&question, status);
            if status == Status::Journaled {
                self.async_questions.taken_in_turn.push(question);
            }
        }
    }

    pub(crate) fn async_taken_in_turn(&self) -> &[String] {
        &self.async_questions.taken_in_turn
    }

    pub(super) fn end_async_turn(&mut self, done: bool) {
        for id in std::mem::take(&mut self.async_questions.taken_in_turn) {
            if !done {
                self.async_questions
                    .cards
                    .get_mut(&id)
                    .expect("taken question")
                    .delivery_uncertain = true;
            }
        }
        self.clear_async_calls();
    }

    fn set_async_status(&mut self, id: &str, status: Status) {
        self.async_questions
            .cards
            .get_mut(id)
            .expect("indexed question")
            .status = status;
        if matches!(status, Status::Closed | Status::Journaled) {
            self.async_questions.outstanding.remove(id);
        }
    }

    pub(super) fn close_async_questions(&mut self) {
        let q = &mut self.async_questions;
        for id in q.outstanding.drain() {
            q.cards.get_mut(&id).expect("indexed question").status = Status::Closed;
        }
    }

    pub(super) fn track_async_calls(&mut self, message: &crate::Message) {
        if message.role == crate::ROLE_ASSISTANT {
            self.async_questions.open_calls.extend(
                message
                    .tool_calls
                    .iter()
                    .filter(|call| call.name == TOOL)
                    .map(|call| call.id.clone()),
            );
        } else if message.role == ROLE_TOOL {
            self.async_questions
                .open_calls
                .remove(&message.tool_call_id);
        }
    }

    pub(super) fn clear_async_calls(&mut self) {
        self.async_questions.open_calls.clear();
    }
}

fn answer_text(post: &Post, answers: &[crate::Reply]) -> String {
    use std::fmt::Write as _;
    let mut text = format!("Reply to EV async question {}:", post.id);
    for (q, answer) in post.questions.iter().zip(answers) {
        writeln!(text, "\nQuestion: {}", q.question).expect("write to string");
        write!(text, "Answer: {}", q.describe(answer)).expect("write to string");
    }
    text
}
