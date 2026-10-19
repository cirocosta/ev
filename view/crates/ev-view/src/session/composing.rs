//! The message box: what it sends, the commands it suggests and runs,
//! and the model and effort picked for the next message.

use ev_client::Client;
use ev_protocol::{Input, QUEUE, STEER};
use gpui::{AnyElement, Context, Entity, Subscription};

use super::SessionView;
use super::steering::{Outcome, has_control};
use crate::commands::{self, Command, Pick, Suggestion};
use crate::composer::{self, Chips, Choice, Composer, Picker, Waiting};
use crate::editor::{Editor, EditorEvent};
use crate::review;
/// What a second Enter does while another client has control: take
/// control and send, or take control and run a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Confirm {
    Send,
    Run(Command),
}

/// The commands that match the box, while it holds a command.
#[derive(Default)]
pub(super) struct Slash {
    pub(super) items: Option<Vec<Suggestion>>,
    /// The highlighted suggestion.
    at: usize,
    /// The text the suggestions were made for.
    text: String,
}

impl SessionView {
    pub(crate) fn has_local_work(&self, cx: &gpui::App) -> bool {
        self.file_blocks_close(cx)
            || !self.editor.read(cx).text().is_empty()
            || !self.sending.is_empty()
            || self.unsent.is_some()
            || !self.initial_unsent.is_empty()
            || !self.handoff_draft.is_empty()
            || !self.attaching.pending.is_empty()
    }

    /// Transfers the first prompt without interpreting slash commands or changing its ID.
    pub(crate) fn accept_initial(
        &mut self,
        input: Option<Input>,
        draft: &str,
        cx: &mut Context<Self>,
    ) {
        if self.unsent.is_some() || self.editor_sends > 0 {
            append_draft(&mut self.handoff_draft, draft);
        } else {
            let mut text = self.editor.read(cx).text().to_owned();
            append_draft(&mut text, draft);
            self.set_box(&text, cx);
        }
        if let Some(input) = input {
            self.submit_initial(input, false);
        }
        cx.notify();
    }

    /// The first prompt never returns to the box: it already holds the next draft.
    fn submit_initial(&mut self, input: Input, claim: bool) {
        self.sending.push(input.clone());
        let sent = input.clone();
        self.run(
            claim,
            move |client, session| client.submit(session, &sent),
            move |view, result, _| {
                let Err(err) = result else { return };
                view.sending.retain(|s| s.id != input.id);
                if view.transcript.state.seen(&input.id) {
                    return;
                }
                if err.code() == Some("not_controller") {
                    view.steering.taken();
                }
                view.notice = Some(format!(
                    "Could not send first prompt: {err}. Press Send to retry; your next draft is unchanged."
                ));
                view.initial_unsent.push(input);
            },
        );
    }

    /// Keys of the box: Enter sends, Esc stops the turn, and while the
    /// box holds a command, keys pick among its suggestions. The send
    /// button and the suggestions follow what the box holds.
    pub(super) fn box_events(editor: &Entity<Editor>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &EditorEvent, cx| match e {
                EditorEvent::Pasted => view.attach_pasted(cx),
                _ if view.slash.items.is_some() => view.slash_key(*e, cx),
                EditorEvent::Send => view.send(false, false, cx),
                EditorEvent::Queue => view.send(true, false, cx),
                EditorEvent::Interrupt => view.escape(cx),
                EditorEvent::Complete | EditorEvent::Move(_) => {}
            }),
            cx.observe(editor, |view, _, cx| {
                view.edited(cx);
                cx.notify();
            }),
        ]
    }

    /// Says in the empty box what Enter does: steer while a turn runs.
    pub(super) fn sync_placeholder(&self, cx: &mut Context<Self>) {
        let placeholder = if self.transcript.state.turn.is_some() {
            "Steer the running turn"
        } else {
            PLACEHOLDER
        };
        self.editor
            .update(cx, |editor, _| editor.set_placeholder(placeholder));
    }

    /// Sends what the box holds: now, into the running turn or as a new
    /// one, or queued for the next turn. When another client has control,
    /// the reader confirms first, by `take` or by a second Enter.
    pub fn send(&mut self, queue: bool, take: bool, cx: &mut Context<Self>) {
        // a command runs instead; the button that takes control
        // confirms it as a second Enter would.
        self.initial_unsent
            .retain(|input| !self.transcript.state.seen(&input.id));
        let retrying = !self.initial_unsent.is_empty();
        if !retrying && let Some(items) = &self.slash.items {
            if let Some(Suggestion {
                pick: Pick::Run(command),
                ..
            }) = items.get(self.slash.at)
                && take
            {
                self.confirm = Some(Confirm::Run(*command));
            }
            self.slash_key(EditorEvent::Send, cx);
            return;
        }
        let text = self.editor.read(cx).text().trim().to_string();
        // drafts go as a review, with the box as its summary.
        let review = self.review(&text);
        if !retrying && text.is_empty() && review.is_none() && self.attaching.pending.is_empty() {
            return;
        }
        let attachments = match if retrying {
            Ok(Vec::new())
        } else {
            self.attaching.ready()
        } {
            Ok(attachments) => attachments,
            Err(why) => {
                self.notice = Some(why);
                cx.notify();
                return;
            }
        };
        if self.transcript.state.closed {
            self.notice = Some("This session is closed".into());
            cx.notify();
            return;
        }
        let claim = match self.takes() {
            Some(who) if !take && self.confirm != Some(Confirm::Send) => {
                self.confirm = Some(Confirm::Send);
                self.notice = Some(has_control(
                    who,
                    "Press Enter again to take control and send.",
                ));
                cx.notify();
                return;
            }
            takes => takes.is_some(),
        };
        self.confirm = None;
        self.notice = None;
        if retrying {
            let input = self.initial_unsent.remove(0);
            self.submit_initial(input, claim);
            cx.notify();
            return;
        }
        // text that failed to send keeps its id, so a send that reached
        // the server after all is not recorded twice.
        let id = match self.unsent.take() {
            Some(unsent) if unsent.text == text && unsent.attachments == attachments => unsent.id,
            _ => ev_client::new_input_id(),
        };
        let input = Input {
            id,
            text,
            mode: if queue { QUEUE } else { STEER }.into(),
            review,
            attachments,
            voice: None,
        };
        self.sending.push(input.clone());
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        self.attaching.pending.clear();
        self.at_tail.set(true);
        let sent = input.clone();
        // a picked model or effort applies from this message on.
        let change = self.change();
        self.editor_sends += 1;
        self.run(
            claim,
            move |client, session| {
                if change != ev_protocol::Change::default() {
                    client.configure(session, &change)?;
                }
                client.submit(session, &sent)
            },
            move |view, result, cx| {
                view.editor_sends -= 1;
                if result.is_ok() {
                    view.restore_handoff_draft(cx);
                    view.choice = ev_protocol::Change::default();
                    if let Some(review) = &input.review {
                        view.reviewed(review, cx);
                    }
                }
                view.sent(input, result, cx);
            },
        );
        cx.notify();
    }

    fn restore_handoff_draft(&mut self, cx: &mut Context<Self>) {
        if self.unsent.is_some() || self.editor_sends > 0 || self.handoff_draft.is_empty() {
            return;
        }
        let mut text = self.editor.read(cx).text().to_owned();
        append_draft(&mut text, &std::mem::take(&mut self.handoff_draft));
        self.set_box(&text, cx);
    }

    /// Takes a failed send back into the box, unless the server recorded it.
    fn sent(&mut self, input: Input, result: Outcome, cx: &mut Context<Self>) {
        // a sent input leaves the list when the server records it.
        let Err(err) = result else { return };
        self.sending.retain(|s| s.id != input.id);
        // the request failed on its way back, but the input arrived.
        if self.transcript.state.seen(&input.id) {
            self.restore_handoff_draft(cx);
            return;
        }
        let typed = self.editor.read(cx).text().trim().to_string();
        let text = if typed.is_empty() {
            input.text.clone()
        } else {
            format!("{}\n{typed}", input.text)
        };
        self.editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        self.restore_attachments(&input.attachments);
        self.notice = Some(match err.code() {
            Some("not_controller") => {
                self.steering.taken();
                "Another client took control first; your message is back in the box".into()
            }
            Some("closed") => "This session is closed".into(),
            _ => format!("Could not send: {err}. Your message is back in the box."),
        });
        self.unsent = Some(input);
    }

    /// Input that waits: sent by this viewer and not yet recorded, or
    /// recorded by the server and not yet run.
    fn waiting(&self) -> Vec<Waiting> {
        let running = self.transcript.state.turn.is_some();
        // a review reads as its count, not as the text the model reads.
        let text = |input: &Input| match &input.review {
            Some(r) => format!("Review: {}", review::count(r.comments.len())),
            None if input
                .voice
                .as_ref()
                .is_some_and(|v| !v.human.trim().is_empty()) =>
            {
                input
                    .voice
                    .as_ref()
                    .map(|v| v.human.clone())
                    .unwrap_or_default()
            }
            None if input.text.is_empty() => images(input.attachments.len()),
            None => input.text.clone(),
        };
        let mine = self.sending.iter().map(|input| Waiting {
            input: None,
            removing: false,
            label: "Sending",
            text: text(input),
        });
        let queued = self.transcript.state.queue().iter().map(|input| Waiting {
            input: Some(input.id.clone()),
            removing: self.steering.discarding.contains(&input.id),
            label: if running && input.mode == STEER {
                "Steering"
            } else {
                "Queued"
            },
            text: text(input),
        });
        queued.chain(mine).collect()
    }

    /// Removes accepted input without taking control or editing the local queue.
    pub fn discard(&mut self, input: String, cx: &mut Context<Self>) {
        if self.takes().is_some()
            || self.transcript.state.closed
            || !self.transcript.state.queue().iter().any(|i| i.id == input)
            || !self.steering.discarding.insert(input.clone())
        {
            return;
        }
        self.notice = None;
        let sent = input.clone();
        self.run(
            false,
            move |client, session| client.discard(session, &sent),
            move |view, result, _| {
                view.steering.discarding.remove(&input);
                if let Err(err) = result {
                    view.failed("remove pending input", &err);
                }
            },
        );
        cx.notify();
    }

    /// Follows an edit of the box: a changed text drops what a second
    /// Enter would have done, and suggests again.
    pub(super) fn edited(&mut self, cx: &mut Context<Self>) {
        if self.editor.read(cx).text() == self.slash.text {
            return;
        }
        if self.confirm.take().is_some() {
            self.notice = None;
        }
        self.slash.at = 0;
        self.suggest(cx);
    }

    /// Makes the suggestions for what the box holds.
    pub(super) fn suggest(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().to_string();
        let (model, effort) = self.picked();
        let choices = commands::Choices {
            models: self
                .models
                .of(&self.transcript.state.session.settings.provider),
            efforts: &self.models.efforts,
            model: &model,
            effort: &effort,
            goal: self.goal_status(),
            voice: self.voice_here(cx),
        };
        self.slash.items = commands::suggest(&text, &choices);
        self.slash.text = text;
        let on = self.slash.items.as_ref().is_some_and(|s| !s.is_empty());
        self.editor
            .update(cx, |editor, _| editor.set_suggesting(on));
    }

    /// Replaces what the box holds, and suggests for it at once.
    pub(super) fn set_box(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        self.edited(cx);
    }

    /// A key of the box while it holds a command.
    pub(super) fn slash_key(&mut self, e: EditorEvent, cx: &mut Context<Self>) {
        let count = self
            .slash
            .items
            .as_ref()
            .map_or(0, |s| s.len().min(composer::MAX_CHIPS));
        match e {
            EditorEvent::Move(delta) if count > 0 => {
                // the highlight wraps around the row.
                let back = if delta < 0 { count - 1 } else { 1 };
                self.slash.at = (self.slash.at + back) % count;
            }
            EditorEvent::Interrupt => self.set_box("", cx),
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete if count > 0 => {
                self.pick_slash(self.slash.at, cx);
            }
            EditorEvent::Send | EditorEvent::Queue => {
                self.notice = Some("No command matches; Esc clears the box".into());
            }
            _ => {}
        }
        cx.notify();
    }

    /// Takes a suggestion: runs its command, or shows its choices.
    pub fn pick_slash(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(pick) = self
            .slash
            .items
            .as_ref()
            .and_then(|s| s.get(ix))
            .map(|s| s.pick.clone())
        else {
            return;
        };
        match pick {
            Pick::Choose(command) => self.set_box(&format!("{} ", command.name()), cx),
            Pick::Run(Command::Help) => self.set_box("/", cx),
            Pick::Run(command) => self.command(command, None, cx),
            Pick::With(command, value) => self.command(command, Some(value), cx),
        }
        cx.notify();
    }

    /// Puts the session's next step in the box, to edit before sending.
    pub fn use_next(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_box(text, cx);
        cx.notify();
    }

    pub(super) fn command(
        &mut self,
        command: Command,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // starting the voice takes control: it sends what is asked as us.
        let starts_voice = command == Command::Voice
            && matches!(value.as_deref().map(str::trim), None | Some("" | "on"))
            && self.voice_here(cx) == crate::session::Here::Off;
        let needs_control =
            matches!(command, Command::Close | Command::Stop | Command::Goal) || starts_voice;
        let takes = self.takes().filter(|_| needs_control);
        let claim = takes.is_some();
        if let Some(who) = takes
            && self.confirm != Some(Confirm::Run(command))
        {
            let again = match &value {
                Some(value) => format!("{} {value}", command.name()),
                None => command.name().to_string(),
            };
            self.set_box(&again, cx);
            self.confirm = Some(Confirm::Run(command));
            let what = match command {
                Command::Close => "close the session",
                Command::Goal => "change the goal",
                Command::Voice => "start voice",
                _ => "stop the turn",
            };
            self.notice = Some(has_control(
                who,
                &format!("Press Enter again to take control and {what}."),
            ));
            return;
        }
        self.set_box("", cx);
        match (command, value) {
            (Command::New, _) => self.create_session(cx),
            (Command::Close, _) => self.close(claim),
            (Command::Stop, _) if self.transcript.state.turn.is_none() => {
                self.notice = Some("No turn is running".into());
            }
            (Command::Stop, _) => self.interrupt(cx),
            (Command::Model, Some(value)) => self.pick(Picker::Model, value, cx),
            (Command::Effort, Some(value)) => self.pick(Picker::Effort, value, cx),
            (Command::Fold, _) => self.fold_all(true, cx),
            (Command::Unfold, _) => self.fold_all(false, cx),
            (Command::Timeline, _) => self.toggle_timeline(cx),
            (Command::Goal, Some(value)) => self.change_goal(&value, claim),
            (Command::Voice, value) => self.voice_command(value.as_deref(), claim, cx),
            _ => {}
        }
    }

    /// Starts a session in this one's directory with the model and
    /// effort picked now, and asks the window to open it.
    fn create_session(&mut self, cx: &mut Context<Self>) {
        let (model, effort) = self.picked();
        let session = &self.transcript.state.session;
        let request = ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: session.cwd.clone(),
            model,
            effort,
            permissions: session.settings.permissions.clone(),
        };
        cx.emit(super::RequestNew {
            repository: session
                .workspace
                .as_ref()
                .map(|w| w.repository.as_str())
                .map(str::to_string),
            machine: self.machine.clone(),
            request,
        });
    }

    /// Opens a menu of the message box, or closes it.
    pub fn open_picker(&mut self, picker: Option<Picker>, cx: &mut Context<Self>) {
        self.picker = picker;
        cx.notify();
    }

    /// Picks a model or an effort for the next message.
    pub fn pick(&mut self, picker: Picker, value: String, cx: &mut Context<Self>) {
        match picker {
            Picker::Model => self.choice.model = value,
            Picker::Effort => self.choice.effort = value,
        }
        self.picker = None;
        cx.notify();
    }

    /// The settings the next message changes, given the picks.
    fn change(&self) -> ev_protocol::Change {
        let current = &self.transcript.state.session.settings;
        let differs = |pick: &String, now: &String| {
            if pick.is_empty() || pick == now {
                String::new()
            } else {
                pick.clone()
            }
        };
        ev_protocol::Change {
            model: differs(&self.choice.model, &current.model),
            effort: differs(&self.choice.effort, &current.effort),
            ..Default::default()
        }
    }

    /// The model and effort the next message runs with.
    fn picked(&self) -> (String, String) {
        let settings = &self.transcript.state.session.settings;
        let pick = |pick: &String, now: &String| {
            if pick.is_empty() {
                now.clone()
            } else {
                pick.clone()
            }
        };
        (
            pick(&self.choice.model, &settings.model),
            pick(&self.choice.effort, &settings.effort),
        )
    }

    /// Asks the server what models a session may switch to.
    pub(super) fn fetch_models(client: Client, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let models = cx
                .background_executor()
                .spawn(async move { client.models().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.models = models;
                view.suggest(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The chips over the box: the commands that match it, the draft
    /// review, or the session's next step.
    fn chips(&self, empty: bool) -> Chips<'_> {
        let next = self.label.as_ref().map_or("", |l| l.next.trim());
        match &self.slash.items {
            Some(items) => Chips::Commands {
                items,
                at: self.slash.at,
            },
            None if self.draft_count() > 0 => Chips::Review(self.draft_count()),
            None if empty && !next.is_empty() => Chips::Next(next),
            None => Chips::None,
        }
    }

    /// The box and what sits around it.
    pub(super) fn composer(&self, view: &Entity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let (model, effort) = self.picked();
        let empty = self.initial_unsent.is_empty()
            && self.editor.read(cx).text().trim().is_empty()
            && self.draft_count() == 0
            && self.attaching.pending.is_empty();
        let chips = self.chips(empty);
        Composer {
            editor: &self.editor,
            choice: Choice {
                model: &model,
                effort: &effort,
                models: self
                    .models
                    .of(&self.transcript.state.session.settings.provider),
                efforts: &self.models.efforts,
                open: self.picker,
                view,
            },
            chips,
            attachments: self.attachment_row(view),
            voice: self.voice_bar(view, cx),
            control: self.control(),
            waiting: self.waiting(),
            notice: self.notice.clone(),
            closed: self.transcript.state.closed,
            empty,
        }
        .render(Box::new(
            cx.listener(|view, _, _, cx| view.send(false, true, cx)),
        ))
    }
}

// keep both drafts; never merge into a failed input's retry payload.
fn append_draft(text: &mut String, draft: &str) {
    if draft.is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(draft);
}

pub(super) const PLACEHOLDER: &str = "Send a message";

/// A count of images in words.
fn images(count: usize) -> String {
    if count == 1 {
        "1 image".into()
    } else {
        format!("{count} images")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use serde_json::json;

    #[test]
    fn handoff_preserves_both_drafts_without_changing_failed_input() {
        let mut cx = gpui::TestAppContext::single();
        let view = cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(&mut cx, |view, cx| {
            view.set_box("existing draft", cx);
            view.accept_initial(None, "pending draft", cx);
            assert_eq!(view.editor.read(cx).text(), "existing draft\npending draft");
            view.set_box("failed payload", cx);
            view.unsent = Some(Input {
                id: "failed-stable-id".into(),
                text: "failed payload".into(),
                ..Default::default()
            });
            view.accept_initial(None, "protected pending draft", cx);
            assert_eq!(view.editor.read(cx).text(), "failed payload");
            view.send(false, false, cx);
            assert_eq!(view.sending.last().unwrap().id, "failed-stable-id");
            assert_eq!(view.sending.last().unwrap().text, "failed payload");
            assert_eq!(view.handoff_draft, "protected pending draft");
            view.accept_initial(None, "inflight draft", cx);
            assert_eq!(
                view.editor.read(cx).text(),
                "",
                "handoff cannot enter an in-flight retry's editor"
            );
            assert_eq!(
                view.handoff_draft,
                "protected pending draft\ninflight draft"
            );
        });
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert_eq!(view.unsent.as_ref().unwrap().id, "failed-stable-id");
            assert_eq!(view.editor.read(cx).text(), "failed payload");
            assert_eq!(
                view.handoff_draft,
                "protected pending draft\ninflight draft"
            );
            // simulate successful retry, which releases the protected draft.
            view.unsent = None;
            view.set_box("", cx);
            view.restore_handoff_draft(cx);
            assert_eq!(
                view.editor.read(cx).text(),
                "protected pending draft\ninflight draft"
            );
            assert_eq!(view.handoff_draft, "");
            let old = Input {
                id: "old-initial".into(),
                text: "old".into(),
                ..Default::default()
            };
            view.initial_unsent.push(old);
            view.accept_initial(
                Some(Input {
                    id: "new-initial".into(),
                    text: "queued prompt".into(),
                    mode: QUEUE.into(),
                    ..Default::default()
                }),
                "next draft",
                cx,
            );
        });
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert_eq!(view.initial_unsent.len(), 2);
            assert_eq!(view.initial_unsent[0].id, "old-initial");
            assert_eq!(view.initial_unsent[1].id, "new-initial");
            assert_eq!(view.initial_unsent[1].text, "queued prompt");
            assert_eq!(view.initial_unsent[1].mode, QUEUE);
            assert_eq!(
                view.editor.read(cx).text(),
                "protected pending draft\ninflight draft\nnext draft"
            );
            view.send(false, false, cx);
            assert_eq!(view.sending.last().unwrap().id, "old-initial");
            view.send(false, false, cx);
            assert_eq!(view.sending.last().unwrap().id, "new-initial");
            assert_eq!(
                view.editor.read(cx).text(),
                "protected pending draft\ninflight draft\nnext draft"
            );
        });
    }

    #[test]
    fn initial_failure_retries_same_input_without_touching_next_draft() {
        let mut cx = gpui::TestAppContext::single();
        let input = Input {
            id: "initial-stable-id".into(),
            text: "first prompt".into(),
            mode: QUEUE.into(),
            ..Default::default()
        };
        let view = cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.accept_initial(Some(input.clone()), "next draft", cx);
            view
        });
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert_eq!(view.editor.read(cx).text(), "next draft");
            assert_eq!(view.sending, [] as [Input; 0]);
            view.send(false, false, cx);
            let retried = view.sending.last().expect("initial input is retryable");
            assert_eq!(retried.id, input.id);
            assert_eq!(retried.text, input.text);
            assert_eq!(retried.mode, QUEUE);
            assert_eq!(view.editor.read(cx).text(), "next draft");
        });
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            view.set_box("edited next draft", cx);
            view.send(false, false, cx);
            assert_eq!(view.sending.last().unwrap().id, input.id);
            assert_eq!(view.editor.read(cx).text(), "edited next draft");
        });
    }

    #[test]
    fn discard_dispatch_requires_accepted_input_and_never_takes_control() {
        let mut cx = gpui::TestAppContext::single();
        cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            for (seq, kind, payload) in [
                (1, "session", json!({"id":"test","cwd":"/tmp"})),
                (
                    2,
                    "input",
                    json!({"id":"accepted","text":"wait","mode":"queue"}),
                ),
            ] {
                let mut event = json!({"seq":seq,"time":"2026-10-18T10:00:00Z","type":kind});
                event[kind] = payload;
                view.apply(
                    vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                        Box::new(serde_json::from_value(event).unwrap()),
                    ))],
                    cx,
                );
            }
            view.steering.controller = "terminal".into();
            view.discard("accepted".into(), cx);
            assert!(view.steering.discarding.is_empty());
            assert_eq!(view.steering.controller, "terminal");
            view.steering.controller = view.client.id().into();
            view.discard("not-accepted".into(), cx);
            assert!(view.steering.discarding.is_empty());
            view.discard("accepted".into(), cx);
            view.discard("accepted".into(), cx);
            assert_eq!(view.steering.discarding.len(), 1);
            assert!(view.steering.discarding.contains("accepted"));
            assert_eq!(
                view.transcript.state.queue().len(),
                1,
                "dispatch must wait for the authoritative discard event"
            );
            view
        });
    }
}
