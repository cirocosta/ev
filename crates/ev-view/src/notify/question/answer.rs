//! A compact answer belongs to the question, not to any one surface.

#[cfg(test)]
mod tests;

use ev_gui::Context;
use ev_protocol::{Answer, Question};

use super::super::{Inbox, InboxEvent, NotificationKey};
use crate::question::Draft;

pub(in crate::notify) struct Response {
    pub question: Question,
    pub draft: Draft,
    pub notice: Option<String>,
    pub confirm: bool,
    pub accepted: bool,
    generation: String,
}

impl Response {
    fn new(question: Question) -> Self {
        Self {
            draft: Draft::new(&question),
            question,
            notice: None,
            confirm: false,
            accepted: false,
            generation: ev_client::new_input_id(),
        }
    }

    pub fn ready(&self) -> bool {
        !self.draft.picks[self.draft.step].is_empty()
    }
}

impl Inbox {
    /// Discard drafts whose source disappeared or changed, including same-id edits.
    pub(in crate::notify) fn sync_answers(&mut self) {
        let feeds = &self.feeds;
        self.answers.retain(|key, response| {
            feeds
                .iter()
                .find(|f| f.machine == key.0)
                .and_then(|f| f.items.list.iter().find(|n| n.id == key.1))
                .is_some_and(|n| {
                    n.done.is_empty() && n.question.as_ref() == Some(&response.question)
                })
        });
    }

    fn response_mut(&mut self, key: &NotificationKey, id: &str) -> Option<&mut Response> {
        let question = self.get(key)?.question.as_ref()?;
        if question.id != id || !self.get(key)?.done.is_empty() || question.questions.is_empty() {
            return None;
        }
        let question = question.clone();
        let response = self
            .answers
            .entry(key.clone())
            .or_insert_with(|| Response::new(question.clone()));
        if response.question != question {
            *response = Response::new(question);
        }
        Some(response)
    }

    pub(in crate::notify) fn pick_answer(
        &mut self,
        key: &NotificationKey,
        id: &str,
        step: usize,
        option: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(response) = self.response_mut(key, id) else {
            return;
        };
        if response.draft.sending || response.draft.step != step {
            return;
        }
        response
            .draft
            .pick(&response.question.questions[step], option);
        response.confirm = false;
        response.notice = None;
        cx.notify();
    }

    pub(in crate::notify) fn answer_step(
        &mut self,
        key: &NotificationKey,
        id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let Some(response) = self.response_mut(key, id) else {
            return;
        };
        if response.draft.sending || (delta > 0 && !response.ready()) {
            return;
        }
        let Some(next) = response.draft.step.checked_add_signed(delta) else {
            return;
        };
        if next >= response.question.questions.len() {
            self.send_answer(key, id, cx);
            return;
        }
        response.draft.step = next;
        response.confirm = false;
        response.notice = None;
        cx.notify();
    }

    fn send_answer(&mut self, key: &NotificationKey, id: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client(&key.0) else {
            return;
        };
        let Some(session) = self.get(key).map(|n| n.target.session.clone()) else {
            return;
        };
        let Some(response) = self.response_mut(key, id) else {
            return;
        };
        // visiting the final step is not proof that every query was answered.
        if response.draft.sending || response.draft.picks.iter().any(Vec::is_empty) {
            return;
        }
        let answer = Answer {
            question: id.to_string(),
            answers: response.draft.replies(),
            reason: String::new(),
        };
        let generation = response.generation.clone();
        let claim = response.confirm;
        response.confirm = false;
        response.notice = None;
        response.draft.sending = true;
        let key = key.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move {
                    if claim {
                        client.claim(&session)?;
                    }
                    client.answer(&session, &answer)
                })
                .await;
            let _ = this.update(cx, |inbox, cx| {
                let Some(response) = inbox
                    .answers
                    .get_mut(&key)
                    .filter(|r| r.generation == generation)
                else {
                    return;
                };
                match sent {
                    Ok(()) => response.accepted = true,
                    Err(err) => {
                        response.draft.sending = false;
                        response.confirm = err.code() == Some("not_controller");
                        response.notice = Some(if response.confirm {
                            "Another client has control. Send again to take control and answer."
                                .into()
                        } else {
                            format!("Could not send the answer: {err}")
                        });
                    }
                }
                cx.emit(InboxEvent::Changed {
                    machine: key.0.clone(),
                    session: inbox
                        .get(&key)
                        .map(|n| n.target.session.clone())
                        .unwrap_or_default(),
                });
                cx.notify();
            });
        })
        .detach();
    }
}
