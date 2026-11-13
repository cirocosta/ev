//! The message box: what it sends, the commands it suggests and runs,
//! and the model and effort picked for the next message.

use ev_client::Client;
use ev_gui::{AnyElement, Context, Entity, Subscription};
use ev_protocol::{Input, QUEUE, STEER};

use super::SessionView;
use super::naming::{Field, Surface};
use super::steering::{Outcome, has_control};
use crate::commands::{self, Command, Pick, Suggestion};
use crate::composer::{self, Chips, Choice, Composer, Mode, Picker, Waiting};
use crate::editor::{Editor, EditorEvent};
use crate::review;
/// What a second Enter does while another client has control: take
/// control and send, or take control and run a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Confirm {
    Send,
    Run {
        command: Command,
        value: Option<String>,
        composer: bool,
    },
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
    pub(crate) fn editing_draft(&self) -> bool {
        self.draft.is_some()
    }

    pub(crate) fn close_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(draft) = self.draft.as_ref().filter(|_| self.conversation_in_front()) else {
            return false;
        };
        draft.close(cx);
        true
    }

    pub(crate) fn dirty_draft(&self, cx: &ev_gui::App) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.dirty(cx))
    }

    fn edit_draft(&mut self, cx: &mut Context<Self>) {
        if self.draft.is_none() && !self.composer_hidden() {
            self.draft = crate::draft_editor::Surface::open(&self.editor, cx, |view, cx| {
                view.draft = None;
                view.refocus = super::naming::Refocus::Box;
                cx.notify();
            });
            cx.notify();
        }
    }

    /// Whether closing the view would lose what the reader did here: a
    /// file or message draft (a failed send is back in the box), or a
    /// send still on its way.
    pub(crate) fn has_local_work(&self, cx: &ev_gui::App) -> bool {
        self.fork_composer.is_some()
            || !self.fork_recoveries.is_empty()
            || self.file_blocks_close(cx)
            || !self.editor.read(cx).text().trim().is_empty()
            || !self.attaching.pending.is_empty()
            || self.has_image_edit(cx)
            || !self.sending.is_empty()
            || self.submitting.is_some()
    }

    #[cfg(test)]
    pub(crate) fn box_text(&self, cx: &ev_gui::App) -> String {
        self.editor.read(cx).text().to_owned()
    }

    #[cfg(test)]
    pub(crate) fn box_focused(&self, window: &ev_gui::Window, cx: &ev_gui::App) -> bool {
        ev_gui::Focusable::focus_handle(self.editor.read(cx), cx).is_focused(window)
    }

    /// Takes over what the reader wrote while the session was set up:
    /// the draft joins the box, and the queued first message goes as is,
    /// with its id, even when it reads as a command. A failed send comes
    /// back into the box as any other does.
    pub(crate) fn accept_initial(
        &mut self,
        input: Option<Input>,
        draft: &str,
        cx: &mut Context<Self>,
    ) {
        if !draft.is_empty() {
            let current = self.editor.read(cx).text();
            let text = if current.is_empty() {
                draft.to_owned()
            } else {
                format!("{current}\n{draft}")
            };
            self.set_box(&text, cx);
        }
        if let Some(input) = input {
            self.sending.push(input.clone());
            let sent = input.clone();
            self.run(
                false,
                move |client, session| client.submit(session, &sent),
                move |view, result, cx| view.sent(input, result, cx),
            );
        }
        cx.notify();
    }

    /// Keys of the box: Enter sends, Esc returns to reading, and while the
    /// box holds a command, keys pick among its suggestions. The send
    /// button and the suggestions follow what the box holds.
    pub(super) fn box_events(editor: &Entity<Editor>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &EditorEvent, cx| match e {
                _ if view.initial_event(*e, cx) => {}
                _ if view.feed_search.is_some() => {}
                _ if view.reviewing.composing.is_some() => {}
                EditorEvent::EditDraft => view.edit_draft(cx),
                EditorEvent::Pasted => view.attach_pasted(cx),
                EditorEvent::Send | EditorEvent::Queue if view.fork_composer.is_some() => {
                    view.create_composed_fork(cx);
                }
                EditorEvent::Interrupt if view.fork_composer.is_some() => {
                    view.cancel_fork_composer(cx);
                }
                _ if view.slash.items.is_some() => view.slash_key(*e, cx),
                EditorEvent::Send => view.send(false, false, cx),
                EditorEvent::Queue => view.send(true, false, cx),
                EditorEvent::Interrupt => view.escape(cx),
                EditorEvent::Complete | EditorEvent::Move(_) => {}
            }),
            // a change of the box redraws this view, an ancestor of the
            // box, but leaves the transcript pane as it was drawn.
            cx.observe(editor, |view, _, cx| {
                view.panes.box_changed();
                view.edited(cx);
            }),
        ]
    }

    /// Says in the empty box what Enter does: steer while a turn runs.
    pub(super) fn sync_placeholder(&self, cx: &mut Context<Self>) {
        let placeholder = if self.fork_composer.is_some() {
            "Optional first prompt for the fork"
        } else if self
            .transcript
            .turns()
            .next_back()
            .is_some_and(ev_protocol::Turn::compact_requested)
            && self.transcript.state.turn.is_some()
        {
            // a compaction takes no steer: what is sent waits for it.
            "Message for the next turn"
        } else if self.transcript.state.turn.is_some() {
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
    #[expect(
        clippy::too_many_lines,
        reason = "keep submission and draft recovery together"
    )]
    pub fn send(&mut self, queue: bool, take: bool, cx: &mut Context<Self>) {
        if self.initial_send(queue, cx) {
            return;
        }
        if self.attaching.markup.is_some() {
            self.notice = Some("Finish or cancel the image annotation before sending".into());
            cx.notify();
            return;
        }
        if self.composer_hidden() || self.submitting.is_some() {
            return;
        }
        if self.fork_composer.is_some() {
            self.create_composed_fork(cx);
            return;
        }
        if self.send_slash(take, cx) {
            return;
        }
        let text = self.editor.read(cx).text().trim().to_string();
        // drafts go as a review, with the box as its summary.
        let review = self.review(&text);
        if let Some(review) = &review
            && let Err(error) = review.check()
        {
            self.notice = Some(format!(
                "Cannot send review: {error}. Edit or delete the saved comments, or select a smaller range."
            ));
            cx.notify();
            return;
        }
        if text.is_empty() && review.is_none() && self.attaching.pending.is_empty() {
            return;
        }
        let attachments = match self.attaching.ready() {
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
                    &crate::shortcuts::hints::takeover("composer.send", "send", "Click Send", cx),
                ));
                cx.notify();
                return;
            }
            takes => takes.is_some(),
        };
        let Some((revision, _)) = self.editor.read(cx).draft_snapshot() else {
            return;
        };
        self.confirm = None;
        self.notice = None;
        let id = self.send_id(&text, &attachments, review.as_ref());
        let input = Input {
            id,
            text,
            mode: if queue { QUEUE } else { STEER }.into(),
            review,
            attachments,
            voice: None,
            resume: None,
            implementation: None,
            compact: false,
        };
        self.sending.push(input.clone());
        self.submitting = Some(revision);
        let attachment_keys: Vec<_> = self.attaching.pending.iter().map(|p| p.key).collect();
        let sent = input.clone();
        // a picked model or effort applies from this message on.
        let change = self.change();
        let selection = self.choice.clone();
        self.run(
            claim,
            move |client, session| {
                if change != ev_protocol::Change::default() {
                    client.configure(session, &change)?;
                }
                client.submit(session, &sent)
            },
            move |view, result, cx| {
                let accepted = result.is_ok() || view.transcript.state.seen(&input.id);
                view.finish_draft(Some(revision), accepted, cx);
                if accepted {
                    view.attaching
                        .pending
                        .retain(|p| !attachment_keys.contains(&p.key));
                    if view.choice == selection {
                        view.choice = ev_protocol::Change::default();
                    }
                    if let Some(review) = &input.review {
                        view.reviewed(review, cx);
                    }
                } else if let Err(err) = result {
                    view.sending.retain(|s| s.id != input.id);
                    view.failed("send", &err);
                    view.unsent = Some(input);
                }
            },
        );
        cx.notify();
    }

    fn send_slash(&mut self, take: bool, cx: &mut Context<Self>) -> bool {
        // a command runs instead; the button that takes control
        // confirms it as a second Enter would.
        if let Some(items) = &self.slash.items {
            if let Some(Suggestion {
                pick: Pick::Run(command),
                ..
            }) = items.get(self.slash.at)
                && take
            {
                self.confirm = Some(Confirm::Run {
                    command: *command,
                    value: None,
                    composer: true,
                });
            }
            self.slash_key(EditorEvent::Send, cx);
            return true;
        }
        false
    }

    // a failed send keeps its id if its content is unchanged, so a request
    // that reached the server after all is not recorded twice.
    fn send_id(
        &mut self,
        text: &str,
        attachments: &[ev_protocol::Attachment],
        review: Option<&ev_protocol::Review>,
    ) -> String {
        match self.unsent.take() {
            Some(unsent)
                if unsent.implementation.is_none()
                    && unsent.text == text
                    && unsent.attachments == attachments
                    && unsent.review.as_ref() == review =>
            {
                unsent.id
            }
            _ => ev_client::new_input_id(),
        }
    }

    /// Takes a failed send back into the box, unless the server recorded it.
    fn sent(&mut self, input: Input, result: Outcome, cx: &mut Context<Self>) {
        // a sent input leaves the list when the server records it.
        let Err(err) = result else { return };
        self.sending.retain(|s| s.id != input.id);
        // the request failed on its way back, but the input arrived.
        if self.transcript.state.seen(&input.id) {
            return;
        }
        let text = composer::stack(&input.text, self.editor.read(cx).text());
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
            None if input.compact => ev_protocol::COMPACT_LABEL.into(),
            None if input.text.is_empty() => {
                crate::tools::plural(input.attachments.len(), "image", "images")
            }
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
        if self.initial.is_some() {
            self.slash = Slash::default();
            return;
        }
        if self.fork_composer.is_some() {
            self.slash = Slash::default();
            self.editor
                .update(cx, |editor, _| editor.set_suggesting(false));
            return;
        }
        let text = self.editor.read(cx).text().to_string();
        let (model, effort) = self.picked();
        let choices = commands::Choices {
            models: self.models.of(self.picked_provider()),
            efforts: self.models.efforts_of(self.picked_provider()),
            model: &model,
            effort: &effort,
            goal: self.goal_status(),
            goals: self.goals,
            voice: self.voice_here(cx),
        };
        self.slash.items = commands::suggest(&text, &choices);
        self.slash.text = text;
        let on = self.slash.items.as_ref().is_some_and(|s| !s.is_empty());
        self.editor
            .update(cx, |editor, _| editor.set_suggesting(on));
    }

    /// Replaces what the box holds, and suggests for it at once.
    pub fn prefill(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_box(text, cx);
    }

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
                self.notice = Some(format!(
                    "No command matches; {}",
                    crate::shortcuts::hints::clear(cx)
                ));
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
            Pick::Unavailable => {}
            Pick::Choose(command) => self.set_box(&format!("{} ", command.name()), cx),
            Pick::Run(Command::Help) => self.set_box("/", cx),
            Pick::Run(command) => self.command(command, None, cx),
            Pick::With(command, value) => self.command(command, Some(value), cx),
        }
        cx.notify();
    }

    pub(super) fn command(
        &mut self,
        command: Command,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((revision, _)) = self.editor.read(cx).draft_snapshot() else {
            return;
        };
        self.execute_command(command, value, Some(revision), cx);
    }

    /// Header and toolbar actions pass no draft: they must not consume unrelated text.
    pub(super) fn execute_command(
        &mut self,
        command: Command,
        value: Option<String>,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if draft.is_some() && self.submitting.is_some() {
            return;
        }
        if command == Command::Search {
            if self.begin_feed_search(cx) {
                self.finish_draft(draft, true, cx);
                self.confirm = None;
                self.notice = None;
            }
            return;
        }
        if command == Command::Goal
            && !commands::goal_cleanup(value.as_deref().unwrap_or_default(), self.goal_status())
            && let Some(reason) = self.goals.reason()
        {
            self.notice = Some(reason.into());
            return;
        }
        // starting the voice takes control: it sends what is asked as us.
        let starts_voice = command == Command::Voice
            && matches!(value.as_deref().map(str::trim), None | Some("" | "on"))
            && self.voice_here(cx) == crate::session::Here::Off;
        let needs_control = command.needs_control() || starts_voice;
        let takes = self.takes().filter(|_| needs_control);
        let claim = takes.is_some();
        let confirmation = Confirm::Run {
            command,
            value: value.clone(),
            composer: draft.is_some(),
        };
        if let Some(who) = takes
            && self.confirm.as_ref() != Some(&confirmation)
        {
            let again = match &value {
                Some(value) => format!("{} {value}", command.name()),
                None => command.name().to_string(),
            };
            if draft.is_some() {
                self.set_box(&again, cx);
            }
            self.confirm = Some(confirmation);
            let implementation = value.as_deref().is_some_and(|v| v.starts_with("implement"));
            let what = match command {
                Command::Goal => "change the goal",
                Command::Plan if implementation => "implement the plan",
                Command::Plan => "change Plan mode",
                Command::Voice => "start voice",
                Command::Compact => "compact earlier messages",
                _ => "stop the turn",
            };
            let hint = if draft.is_some() {
                crate::shortcuts::hints::takeover("composer.send", what, "Click Send", cx)
            } else {
                format!(
                    "Click {} again to take control and {what}",
                    value.as_deref().unwrap_or(command.name())
                )
            };
            self.notice = Some(has_control(who, &hint));
            return;
        }
        // local UI commands consume the slash text immediately; requests do not.
        if !command.keeps_text() {
            self.finish_draft(draft, true, cx);
        }
        self.confirm = None;
        self.notice = None;
        match (command, value) {
            (Command::New, _) => self.create_session(cx),
            (Command::Archive, _) => cx.emit(super::RequestArchive),
            (Command::Stop, _) if self.transcript.state.turn.is_none() => {
                self.notice = Some("No turn is running".into());
            }
            (Command::Stop, _) => self.interrupt_draft(draft, cx),
            (Command::Model, Some(value)) => {
                self.pick_model(self.picked_provider().to_string(), value, cx);
            }
            (Command::Effort, Some(value)) => self.pick(Picker::Effort, value, cx),
            (Command::Fold, _) => self.fold_command(true, cx),
            (Command::Unfold, _) => self.fold_command(false, cx),
            (Command::Timeline, _) => self.toggle_timeline(cx),
            (Command::Changes, _) => self.switch_changes(cx),
            (Command::Files, _) => self.show_files_tab(cx),
            (Command::Fork, prompt) => {
                self.open_fork_composer(prompt.unwrap_or_default(), cx);
            }
            (Command::Rename, _) => {
                self.start_naming(Field::Title, Surface::Bar, cx);
            }
            (Command::Goal, Some(value)) => self.change_goal(&value, claim, draft),
            (Command::Plan, Some(value))
                if matches!(value.trim(), "implement" | "implement goal") =>
            {
                self.implement_plan(claim, draft, cx);
            }
            (Command::Plan, value) => self.change_planning(value.as_deref(), claim, draft),
            (Command::Voice, value) => self.voice_command(value.as_deref(), claim, draft, cx),
            (Command::Compact, _) => self.compact_conversation(claim, draft),
            _ => {}
        }
    }

    /// Clears only the accepted revision; typing while a request runs is never lost.
    pub(super) fn finish_draft(
        &mut self,
        draft: Option<u64>,
        accepted: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = draft else { return };
        self.submitting = None;
        if accepted && self.draft.is_none() {
            self.editor.update(cx, |editor, cx| {
                let _ = editor.apply_draft(revision, "", cx);
            });
            self.edited(cx);
        }
    }

    pub(super) fn run_draft(
        &mut self,
        claim: bool,
        draft: Option<u64>,
        call: impl FnOnce(&Client, &str) -> Outcome + Send + 'static,
        done: impl FnOnce(&mut Self, Outcome, &mut Context<Self>) + 'static,
    ) {
        if draft.is_some() {
            self.submitting = draft;
        }
        self.run(claim, call, move |view, result, cx| {
            view.finish_draft(draft, result.is_ok(), cx);
            done(view, result, cx);
        });
    }

    /// Queues a compaction request; a running turn finishes first, and the
    /// queued chip says so. A refusal keeps the draft and says why.
    fn compact_conversation(&mut self, claim: bool, draft: Option<u64>) {
        let input = Input {
            id: ev_client::new_input_id(),
            mode: QUEUE.into(),
            compact: true,
            ..Input::default()
        };
        self.run_draft(
            claim,
            draft,
            move |client, id| client.submit(id, &input),
            move |view, result, cx| {
                if let Err(err) = result {
                    view.failed("compact earlier messages", &err);
                    cx.notify();
                }
            },
        );
    }

    fn change_planning(&mut self, value: Option<&str>, claim: bool, draft: Option<u64>) {
        let enabled = match value.map(str::trim) {
            None | Some("" | "on") => true,
            Some("off") => false,
            _ => {
                self.notice = Some("Use /plan, /plan on, /plan off, or /plan implement".into());
                return;
            }
        };
        if let Err(notice) = self.transcript.state.planning_switch_ready() {
            self.notice = Some(notice);
            return;
        }
        if self.file_save_pending() || !self.sending.is_empty() {
            self.notice =
                Some("Wait for pending saves and messages before changing Plan mode".into());
            return;
        }
        self.run_draft(claim, draft, move |client, id| client.set_planning(id, enabled), move |view, result, cx| {
            match result {
                Err(err) => view.failed("change Plan mode", &err),
                Ok(()) => view.notice = Some(if enabled {
                    "Plan mode is on. Send a prompt to create or revise the draft; entering mode does not create a file."
                } else { "Plan mode is off." }.into()),
            }
            cx.notify();
        });
    }

    pub fn open_plan(&mut self, cx: &mut Context<Self>) {
        if let Some(plan) = &self.transcript.state.planning {
            let path = plan.path.clone();
            self.open_file(super::Key::top(0, 0), &path, 1, cx);
        }
    }

    /// Starts a session with the picked settings, sharing an ordinary
    /// directory or allocating a fresh General directory.
    fn create_session(&mut self, cx: &mut Context<Self>) {
        let (model, effort) = self.picked();
        let session = &self.transcript.state.session;
        let request = ev_client::Create {
            id: ev_client::new_input_id(),
            general: session.general,
            cwd: if session.general {
                String::new()
            } else {
                session.cwd.clone()
            },
            provider: self.picked_provider().to_string(),
            model,
            effort,
            permissions: session.settings.permissions.clone(),
            ..ev_client::Create::default()
        };
        cx.emit(super::RequestNew {
            machine: self.machine.clone(),
            request,
        });
    }

    /// Opens a menu of the message box, or closes it.
    pub fn open_picker(&mut self, picker: Option<Picker>, cx: &mut Context<Self>) {
        self.picker = picker;
        self.picker_at = match picker {
            Some(Picker::Model) => self
                .models
                .providers
                .iter()
                .flat_map(|p| p.models.iter().map(move |m| (p.name.as_str(), m.as_str())))
                .position(|(p, m)| p == self.picked_provider() && m == self.picked().0)
                .unwrap_or(0),
            Some(Picker::Effort) => self
                .models
                .efforts_of(self.picked_provider())
                .iter()
                .position(|e| *e == self.picked().1)
                .unwrap_or(0),
            None => 0,
        };
        cx.notify();
    }

    /// Keyboard selection keeps focus on the menu's trigger.
    pub(crate) fn picker_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut ev_gui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.picker else {
            return false;
        };
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt {
            return false;
        }
        let count = match picker {
            Picker::Model => self.models.providers.iter().map(|p| p.models.len()).sum(),
            Picker::Effort => self.models.efforts_of(self.picked_provider()).len(),
        };
        match event.keystroke.key.as_str() {
            "escape" => self.open_picker(None, cx),
            "tab" => {
                self.open_picker(None, cx);
                if modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
            }
            "up" | "down" if count > 0 => {
                self.picker_at = if event.keystroke.key == "up" {
                    (self.picker_at.min(count) + count - 1) % count
                } else {
                    (self.picker_at + 1) % count
                };
                let mut group = 0;
                if picker == Picker::Model {
                    let mut remaining = self.picker_at;
                    for provider in self
                        .models
                        .providers
                        .iter()
                        .filter(|p| !p.models.is_empty())
                    {
                        group += 1;
                        if remaining < provider.models.len() {
                            break;
                        }
                        remaining -= provider.models.len();
                    }
                }
                self.picker_scroll.scroll_to_item(self.picker_at + group);
                cx.notify();
            }
            "enter" | "space" => match picker {
                Picker::Model => {
                    if let Some((provider, model)) = self
                        .models
                        .providers
                        .iter()
                        .flat_map(|p| p.models.iter().map(move |m| (p.name.clone(), m.clone())))
                        .nth(self.picker_at)
                    {
                        self.pick_model(provider, model, cx);
                    }
                }
                Picker::Effort => {
                    if let Some(effort) = self
                        .models
                        .efforts_of(self.picked_provider())
                        .get(self.picker_at)
                        .cloned()
                    {
                        self.pick(Picker::Effort, effort, cx);
                    }
                }
            },
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    pub(crate) fn dismiss_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.picker.is_none() {
            return false;
        }
        self.open_picker(None, cx);
        true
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

    /// Stages both parts of a model choice for this session, not machine defaults.
    pub fn pick_model(&mut self, provider: String, model: String, cx: &mut Context<Self>) {
        let effort = self.picked().1;
        let efforts = self.models.efforts_of(&provider);
        if !efforts.is_empty() && !efforts.contains(&effort) {
            self.choice.effort = efforts
                .iter()
                .find(|effort| effort.as_str() == "low")
                .unwrap_or(&efforts[0])
                .clone();
        }
        self.choice.provider = provider;
        self.pick(Picker::Model, model, cx);
        self.suggest(cx);
    }

    pub(super) fn picked_provider(&self) -> &str {
        if !self.choice.provider.is_empty() {
            return &self.choice.provider;
        }
        let current = self.initial.as_ref().map_or(
            &self.transcript.state.session.settings.provider,
            |initial| &initial.defaults.provider,
        );
        if current.is_empty() && !self.models.providers.is_empty() {
            "codex"
        } else {
            current
        }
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
        let provider = differs(&self.choice.provider, &current.provider);
        let model = if provider.is_empty() {
            differs(&self.choice.model, &current.model)
        } else {
            self.choice.model.clone()
        };
        ev_protocol::Change {
            provider,
            model,
            effort: differs(&self.choice.effort, &current.effort),
        }
    }

    /// The model and effort the next message runs with.
    pub(super) fn picked(&self) -> (String, String) {
        let settings = self
            .initial
            .as_ref()
            .map_or(&self.transcript.state.session.settings, |initial| {
                &initial.defaults
            });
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

    /// Refreshes machine-owned choices without changing the draft or session settings.
    pub fn refresh_services(&mut self, cx: &mut Context<Self>) {
        self.services_generation += 1;
        self.goals = commands::GoalSupport::Loading;
        Self::fetch_goal_support(self.client.clone(), self.services_generation, cx);
        Self::fetch_models(self.client.clone(), self.services_generation, cx);
        self.suggest(cx);
        cx.notify();
    }

    pub(super) fn fetch_goal_support(client: Client, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (support, defaults) = cx
                .background_executor()
                .spawn(async move {
                    match client.info() {
                        Ok(info) => {
                            let support = if info.capabilities.iter().any(|c| c == "goals") {
                                commands::GoalSupport::Available
                            } else {
                                commands::GoalSupport::Unavailable
                            };
                            (support, Some(info.defaults))
                        }
                        Err(_) => (commands::GoalSupport::Failed, None),
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.services_generation != generation {
                    return;
                }
                view.goals = support;
                if let (Some(initial), Some(defaults)) = (&mut view.initial, defaults) {
                    initial.defaults = defaults;
                }
                view.suggest(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks the server what models a session may switch to.
    pub(super) fn fetch_models(client: Client, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let models = cx
                .background_executor()
                .spawn(async move { client.models().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.services_generation != generation {
                    return;
                }
                view.models = models;
                view.suggest(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The chips over the box: the commands that match it, the draft
    /// review. Session-generated next-message suggestions are not displayed.
    fn chips(&self) -> Chips<'_> {
        match &self.slash.items {
            Some(items) => Chips::Commands {
                items,
                at: self.slash.at,
            },
            None if self.draft_count() > 0 => Chips::Review(self.draft_count()),
            None => Chips::None,
        }
    }

    /// Stop always targets this session, independently of the draft's destination.
    pub(super) fn composer_stop(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use ev_gui::{ParentElement as _, Styled as _, div, prelude::*, px};
        if !self.transcript.state.can_stop() {
            return None;
        }
        let label = match (
            &self.steering.stopping,
            self.takes(),
            self.fork_composer.is_some(),
        ) {
            (Some(_), _, _) => "Stopping…",
            (None, Some(_), true) => "Take control and stop source",
            (None, Some(_), false) => "Take control and stop",
            (None, None, true) => "Stop source",
            (None, None, false) => "Stop",
        };
        let button = div()
            .id("composer-stop")
            .debug_selector(|| "composer-stop-button".into())
            .tab_index(0)
            .min_h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded_md()
            .text_xs()
            .text_color(crate::theme::danger())
            .child(crate::icons::icon(
                crate::icons::Icon::Square,
                12.,
                crate::theme::danger(),
            ))
            .child(label)
            .on_key_down(ev_view_ui::controls::tab_navigation);
        Some(
            if self.steering.stopping.is_some() {
                button.opacity(0.45).cursor_default()
            } else {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(crate::theme::fade(crate::theme::danger(), 0.06)))
                    .on_click(cx.listener(|view, _, _, cx| view.interrupt(cx)))
            }
            .into_any_element(),
        )
    }

    /// The footer's pencil: an empty sheet to draw on. A fork prompt is
    /// literal text, so it takes no drawings.
    fn composer_draw(&self, view: &Entity<Self>) -> Option<crate::composer::OnClick> {
        if self.fork_composer.is_some() {
            return None;
        }
        let view = view.clone();
        Some(Box::new(
            move |_: &ev_gui::ClickEvent, window: &mut ev_gui::Window, cx: &mut ev_gui::App| {
                view.update(cx, |view, cx| view.start_canvas(window, cx));
            },
        ))
    }

    /// The footer microphone. A session being set up has no voice target
    /// yet, and a fork draft speaks for the source, so neither offers it.
    fn composer_voice(
        &self,
        view: &Entity<Self>,
        cx: &ev_gui::App,
    ) -> Option<(bool, crate::composer::OnClick)> {
        if self.initial.is_some() || self.fork_composer.is_some() || self.hub().is_none() {
            return None;
        }
        let live = self.voice_here(cx) != super::voicing::Here::Off;
        let view = view.clone();
        Some((
            live,
            Box::new(
                move |_: &ev_gui::ClickEvent, _: &mut ev_gui::Window, cx: &mut ev_gui::App| {
                    view.update(cx, Self::toggle_voice);
                },
            ),
        ))
    }

    /// The box and what sits around it.
    pub(super) fn composer(
        &self,
        view: &Entity<Self>,
        window: &ev_gui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(search) = self.search_composer(view, cx) {
            return search;
        }
        if let Some(comment) = self.comment_composer(view, window, cx) {
            return comment;
        }
        if let Some(question) = self.question_composer(view, window, cx) {
            return question;
        }
        let (model, effort) = self.picked();
        let empty = self.editor.read(cx).text().trim().is_empty()
            && self.draft_count() == 0
            && self.attaching.pending.is_empty();
        let chips = self.chips();
        let voice = self.voice_bar(view, cx);
        let surface_height = f32::from(self.surface_size(window).height);
        Composer {
            editor: &self.editor,
            mode: Mode::of(
                self.editor.read(cx).text(),
                self.transcript
                    .state
                    .planning
                    .as_ref()
                    .is_some_and(|plan| plan.enabled),
                self.goal_status(),
            ),
            choice: Choice {
                model: self.initial_label(&model, "Server default model"),
                effort: self.initial_label(&effort, "Default effort"),
                provider: self.picked_provider(),
                models: &self.models,
                efforts: self.models.efforts_of(self.picked_provider()),
                open: self.picker,
                at: self.picker_at,
                scroll: &self.picker_scroll,
                focus: [&self.picker_focus[0], &self.picker_focus[1]],
                view,
            },
            chips,
            send_focus: self.initial.as_ref().map(|initial| initial.send.clone()),
            initial: self.initial.is_some(),
            planning: self.planning_document(view),
            attachments: self.attachment_row(view),
            voice,
            control: if self.fork_composer.is_some() {
                crate::composer::Control::Mine
            } else {
                self.control()
            },
            waiting: self.waiting(),
            notice: if self.submitting.is_some() {
                Some("Submitting…".into())
            } else {
                self.notice.clone()
            },
            aside: self.resume_question(view),
            destination: self.fork_destination(view),
            destination_status: self.fork_status(view),
            submit_label: self.fork_submit_label(),
            stop: self.composer_stop(cx),
            context: self.context_dock(view, surface_height, cx),
            surface_height,
            draw: self.composer_draw(view),
            voice_toggle: self.composer_voice(view, cx),
            machine: self
                .initial
                .as_ref()
                .filter(|_| !self.machine.is_empty())
                .map(|_| self.machine.as_str()),
            closed: self.transcript.state.closed,
            send_disabled: (empty && self.fork_composer.is_none())
                || self.fork_composer_pending()
                || self.submitting.is_some()
                || self.initial.as_ref().is_some_and(|initial| initial.pending)
                || self
                    .slash
                    .items
                    .as_ref()
                    .and_then(|items| items.get(self.slash.at))
                    .is_some_and(|s| s.pick == Pick::Unavailable),
        }
        .render(
            Box::new(cx.listener(|view, _, _, cx| view.send(false, true, cx))),
            window,
            cx,
        )
    }
}

pub(super) const PLACEHOLDER: &str = "Send a message";

#[cfg(test)]
mod tests {
    #[ev_gui::test]
    fn setup_picker_keyboard_selects_and_escape_dismisses(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("test", "test", cx));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.models = ev_client::Models {
                    providers: vec![ev_client::Provider {
                        name: "codex".into(),
                        models: vec!["first".into(), "second".into()],
                        efforts: Some(vec!["low".into(), "high".into()]),
                    }],
                    ..Default::default()
                };
                view.choice.provider = "codex".into();
                view.choice.model = "first".into();
                view.choice.effort = "low".into();
                view.open_picker(Some(Picker::Model), cx);
                for key in ["down", "enter"] {
                    assert!(view.picker_key(
                        &ev_gui::KeyDownEvent {
                            keystroke: ev_gui::Keystroke::parse(key).unwrap(),
                            is_held: false
                        },
                        window,
                        cx
                    ));
                }
                assert_eq!(view.choice.model, "second");
                assert!(view.picker.is_none());
                view.open_picker(Some(Picker::Effort), cx);
                for key in ["down", "escape"] {
                    assert!(view.picker_key(
                        &ev_gui::KeyDownEvent {
                            keystroke: ev_gui::Keystroke::parse(key).unwrap(),
                            is_held: false
                        },
                        window,
                        cx
                    ));
                }
                assert_eq!(view.choice.effort, "low");
                assert!(view.picker.is_none());
            });
        });
    }

    use super::*;
    use ev_gui::AppContext as _;
    use serde_json::json;

    #[ev_gui::test]
    fn invalid_saved_review_stays_available_for_deletion(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(|cx| crate::session::test_view("test", "test", cx));
        view.update(cx, |view, cx| {
            view.reviewing.drafts = crate::review::Drafts::load_from(None);
            view.reviewing.drafts.comments.push(ev_protocol::Comment {
                kind: ev_protocol::COMMENT_DIFF.into(),
                quote: "q".repeat(8193),
                comment: "short comment".into(),
                ..Default::default()
            });
            view.editor
                .update(cx, |editor, cx| editor.set_text("summary to keep", cx));
            view.send(false, true, cx);
            assert!(view.notice.as_deref().unwrap().contains("Edit or delete"));
            assert!(view.submitting.is_none());
            assert_eq!(view.sending, []);
            assert_eq!(view.editor.read(cx).text(), "summary to keep");
            assert_eq!(view.draft_count(), 1);
            view.delete_comment(0, cx);
            assert!(view.review("summary to keep").is_none());
        });
    }

    #[ev_gui::test]
    fn failed_review_reuses_id_only_when_comments_are_unchanged(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(|cx| crate::session::closed_view("test", "test", cx));
        view.update(cx, |view, _| {
            let review = ev_protocol::Review {
                comments: vec![ev_protocol::Comment {
                    kind: ev_protocol::COMMENT_TEXT.into(),
                    comment: "original".into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let failed = Input {
                id: "failed-review".into(),
                review: Some(review.clone()),
                ..Default::default()
            };
            view.unsent = Some(failed.clone());
            assert_eq!(view.send_id("", &[], Some(&review)), failed.id);
            view.unsent = Some(failed.clone());
            let mut edited = review;
            edited.comments[0].comment = "edited".into();
            assert_ne!(view.send_id("", &[], Some(&edited)), failed.id);
            view.unsent = Some(failed.clone());
            assert_ne!(view.send_id("", &[], None), failed.id);
        });
    }

    #[ev_gui::test]
    fn production_composers_align_and_compact_empty_footer_keeps_controls(
        cx: &mut ev_gui::TestAppContext,
    ) {
        use ev_gui::{px, size};
        cx.update(|cx| {
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.replayed = true;
            view.transcript.state.session.settings.model = "a-long-model-name".into();
            view.transcript.state.session.settings.effort = "high".into();
            view
        });
        for width in [280., 460., 1200.] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            let compose = cx.debug_bounds("composer-field").unwrap();
            assert!(cx.debug_bounds("composer-mode-icon").is_none());
            let footer = cx.debug_bounds("composer-footer").unwrap();
            assert!(footer.top() >= compose.bottom());
            let controls = vec![
                "composer-picker-Model",
                "composer-picker-Effort",
                "composer-send-button",
            ];
            assert!(cx.debug_bounds("composer-shortcut-hint").is_some());
            for selector in controls {
                let bounds = cx.debug_bounds(selector).unwrap();
                assert!(bounds.size.width > px(0.), "{selector}: {bounds:?}");
                assert!(
                    bounds.left() >= footer.left() && bounds.right() <= footer.right(),
                    "{selector}: {bounds:?}, {footer:?}"
                );
            }
            cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            let search = cx.debug_bounds("feed-search-field").unwrap();
            assert!(cx.debug_bounds("composer-mode-icon").is_none());
            assert_eq!(compose.size.width, search.size.width);
            assert!(search.size.height <= px(70.));
            assert_eq!(compose.left(), search.left());
            assert!(cx.debug_bounds("composer-mode-indicator-Search").is_some());
            view.update(cx, SessionView::cancel_feed_search);
            cx.run_until_parked();
        }
    }

    #[test]
    fn new_general_clears_cwd_and_preserves_picked_settings() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("mac", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            let session = &mut view.transcript.state.session;
            session.general = true;
            session.cwd = "/private/general/old".into();
            session.settings.permissions = "allow".into();
            view.choice.provider = "claude".into();
            view.choice.model = "picked".into();
            view.choice.effort = "high".into();
            view
        });
        let requests = cx.new(|cx| {
            cx.subscribe(
                &view,
                |requests: &mut Vec<ev_client::Create>, _, event: &super::super::RequestNew, _| {
                    requests.push(event.request.clone());
                },
            )
            .detach();
            Vec::<ev_client::Create>::new()
        });
        view.update(&mut cx, |view, cx| view.command(Command::New, None, cx));
        cx.run_until_parked();
        requests.read_with(&cx, |requests, _| {
            assert_eq!(requests.len(), 1);
            let request = &requests[0];
            assert!(request.general);
            assert_eq!(request.cwd, "");
            assert_eq!(request.provider, "claude");
            assert_eq!(request.model, "picked");
            assert_eq!(request.effort, "high");
            assert_eq!(request.permissions, "allow");
        });
        view.update(&mut cx, |view, cx| {
            view.transcript.state.session.general = false;
            view.command(Command::New, None, cx);
        });
        cx.run_until_parked();
        requests.read_with(&cx, |requests, _| {
            assert!(!requests[1].general);
            assert_eq!(requests[1].cwd, "/private/general/old");
        });
    }

    #[ev_gui::test]
    fn grouped_composer_menu_selects_the_current_session(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            view.transcript.state.session.settings.provider.clear();
            view.transcript.state.session.settings.model = "shared".into();
            view.replayed = true;
            view.open_picker(Some(Picker::Model), cx);
            view
        });
        cx.simulate_resize(ev_gui::size(ev_gui::px(1200.), ev_gui::px(800.)));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.models.providers = ["codex", "ai-model-router", "claude"]
                .into_iter()
                .map(|name| ev_client::Provider {
                    name: name.into(),
                    models: vec!["shared".into()],
                    ..Default::default()
                })
                .collect();
            view.open_picker(Some(Picker::Model), cx);
        });
        cx.redraw();
        for selector in [
            "model-provider-codex",
            "model-provider-ai-model-router",
            "model-provider-claude",
            "model-option-codex-shared",
            "model-option-ai-model-router-shared",
            "model-option-claude-shared",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(cx.debug_bounds("model-selected-codex-shared").is_some());
        assert!(
            cx.debug_bounds("model-selected-ai-model-router-shared")
                .is_none()
        );
        let row = cx
            .debug_bounds("model-option-ai-model-router-shared")
            .unwrap();
        cx.simulate_click(row.center(), ev_gui::Modifiers::default());
        view.update(cx, |view, cx| {
            assert_eq!(view.change().provider, "ai-model-router");
            assert_eq!(view.change().model, "shared");
            assert_eq!(view.transcript.state.session.id, "d1ff");
            assert_eq!(view.transcript.state.session.settings.provider, "");
            assert_eq!(view.picker, None);
            view.open_picker(Some(Picker::Model), cx);
        });
        cx.redraw();
        assert!(
            cx.debug_bounds("model-selected-ai-model-router-shared")
                .is_some()
        );
    }

    #[test]
    fn model_picker_refreshes_open_slash_suggestions_for_provider() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript.state.session.settings.provider = "codex".into();
            view.transcript.state.session.settings.model = "codex-only".into();
            view.models.providers = [("codex", "codex-only"), ("ai-model-router", "router-only")]
                .into_iter()
                .map(|(provider, model)| ev_client::Provider {
                    name: provider.into(),
                    models: vec![model.into()],
                    ..Default::default()
                })
                .collect();
            view.set_box("/model ", cx);
            assert_eq!(view.slash.items.as_ref().unwrap()[0].label, "codex-only");

            view.pick_model("ai-model-router".into(), "router-only".into(), cx);
            let suggestions = view.slash.items.as_ref().unwrap();
            assert_eq!(suggestions.len(), 1);
            assert_eq!(suggestions[0].label, "router-only");
            view.pick_slash(0, cx);
            assert_eq!(view.change().provider, "ai-model-router");
            assert_eq!(view.change().model, "router-only");
            view
        });
    }

    #[test]
    fn composer_selection_changes_provider_and_model_together() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.models.providers = vec![ev_client::Provider {
                name: "custom".into(),
                models: vec!["custom-model".into()],
                ..Default::default()
            }];
            assert_eq!(
                view.picked_provider(),
                "codex",
                "historical settings must not follow catalog order"
            );
            view.transcript.state.session.settings.provider = "codex".into();
            view.transcript.state.session.settings.model = "shared".into();
            view.pick_model("ai-model-router".into(), "shared".into(), cx);
            let change = view.change();
            assert_eq!(change.provider, "ai-model-router");
            assert_eq!(change.model, "shared");
            assert_eq!(view.picked_provider(), "ai-model-router");
            assert_eq!(view.picked().0, "shared");
            assert_eq!(view.picker, None);
            view.pick_model("claude".into(), "sonnet".into(), cx);
            assert_eq!(view.change().provider, "claude");
            assert_eq!(view.change().model, "sonnet");
            view.pick_model("codex".into(), "shared".into(), cx);
            assert_eq!(view.change(), ev_protocol::Change::default());
            assert_eq!(view.transcript.state.session.settings.provider, "codex");
            assert_eq!(view.transcript.state.session.settings.model, "shared");
            view.models.providers.push(ev_client::Provider {
                name: "claude".into(),
                models: vec!["claude-sonnet-5-5".into()],
                efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            });
            for (source, expected) in [("", "low"), ("minimal", "low"), ("high", "high")] {
                view.choice.effort.clear();
                view.transcript.state.session.settings.effort = source.into();
                view.pick_model("claude".into(), "claude-sonnet-5-5".into(), cx);
                assert_eq!(view.picked().1, expected);
                assert_eq!(
                    view.change().effort,
                    if source == expected { "" } else { expected }
                );
                view.choice.effort.clear();
                view.command(Command::Model, Some("claude-sonnet-5-5".into()), cx);
                assert_eq!(
                    view.picked().1,
                    expected,
                    "slash model choice with {source:?} effort"
                );
                assert_eq!(
                    view.change().effort,
                    if source == expected { "" } else { expected }
                );
            }
            view
        });
    }

    #[test]
    fn planning_command_dispatches_mode_request_instead_of_input() {
        use std::io::{BufRead, Read, Write};
        for (value, enabled) in [(None, true), (Some("on"), true), (Some("off"), false)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = Client::new(
                ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
                "viewer",
            );
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                (request, body)
            });
            let mut cx = ev_gui::TestAppContext::single();
            let view = cx.new(|cx| {
                let mut view = crate::session::closed_view("machine", "session", cx);
                view.client = client;
                view.command(Command::Plan, value.map(str::to_string), cx);
                assert_eq!(view.sending, []);
                view
            });
            cx.run_until_parked();
            let (request, body) = worker.join().unwrap();
            assert_eq!(request, "POST /v1/sessions/session/commands HTTP/1.1\r\n");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                json!({"type":"planning.set","enabled":enabled})
            );
            view.read_with(&cx, |v, _| {
                assert!(v.notice.as_deref().unwrap().contains(if enabled {
                    "Send a prompt"
                } else {
                    "off"
                }));
                if !enabled {
                    assert!(
                        !v.notice
                            .as_deref()
                            .unwrap()
                            .contains("plan remains available"),
                        "mode exit alone does not establish that a draft exists"
                    );
                }
                assert!(v.transcript.state.turn.is_none());
                assert_eq!(v.transcript.state.queue(), []);
            });
        }
    }

    #[test]
    fn archive_review_needs_no_control_and_consumes_only_its_draft() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("machine", "session", cx);
            view.steering.controller = "terminal".into();
            view.set_box("/archive", cx);
            view
        });
        let requests = cx.new(|cx| {
            cx.subscribe(
                &view,
                |count: &mut usize, _, _: &super::super::RequestArchive, _| {
                    *count += 1;
                },
            )
            .detach();
            0_usize
        });
        view.update(&mut cx, |view, cx| {
            view.command(Command::Archive, None, cx);
            assert!(view.confirm.is_none());
            assert!(view.notice.is_none());
            assert_eq!(view.box_text(cx), "");
            assert!(view.submitting.is_none());
            assert_eq!(view.steering.controller, "terminal");
            view.set_box("keep this text", cx);
            view.execute_command(Command::Archive, None, None, cx);
            assert_eq!(view.box_text(cx), "keep this text");
        });
        cx.run_until_parked();
        requests.read_with(&cx, |count, _| assert_eq!(*count, 2));
    }

    #[test]
    fn rejected_plan_keeps_the_exact_draft() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("machine", "session", cx);
            view.transcript.state.turn = Some("busy".into());
            view.set_box("/plan on ", cx);
            view.pick_slash(0, cx);
            assert_eq!(view.box_text(cx), "/plan on ");
            assert!(view.notice.as_deref().unwrap().contains("idle"));
            view
        });
    }

    #[test]
    fn planning_commands_require_control_and_idle_without_starting_input() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "viewer",
            );
            let mut view = SessionView::with_feed(
                "machine".into(),
                "session".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.steering.controller = "terminal".into();
            view.command(Command::Plan, None, cx);
            assert_eq!(
                view.confirm,
                Some(Confirm::Run {
                    command: Command::Plan,
                    value: None,
                    composer: true,
                })
            );
            assert!(view.notice.as_deref().unwrap().contains("Plan mode"));
            assert_eq!(view.editor.read(cx).text(), "/plan");
            assert_eq!(view.sending, []);
            assert!(view.transcript.state.planning.is_none());
            view.steering.controller = "viewer".into();
            view.transcript.state.turn = Some("busy".into());
            view.command(Command::Plan, Some("on".into()), cx);
            assert!(view.notice.as_deref().unwrap().contains("idle"));
            view.transcript.state.turn = None;
            view.stage_file_save();
            view.command(Command::Plan, Some("off".into()), cx);
            assert!(view.notice.as_deref().unwrap().contains("saves"));
            assert_eq!(view.sending, []);
            assert_eq!(view.transcript.state.queue(), []);
            view
        });
    }

    #[test]
    fn initial_message_that_fails_returns_above_the_draft_with_its_id() {
        let mut cx = ev_gui::TestAppContext::single();
        let input = Input {
            id: "first-id".into(),
            text: "/plan first".into(),
            mode: QUEUE.into(),
            ..Default::default()
        };
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.set_box("typed here", cx);
            view.accept_initial(Some(input.clone()), "next draft", cx);
            assert_eq!(view.editor.read(cx).text(), "typed here\nnext draft");
            assert_eq!(view.sending, std::slice::from_ref(&input));
            assert!(view.has_local_work(cx));
            view
        });
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert_eq!(view.sending, [] as [Input; 0]);
            assert_eq!(
                view.unsent.as_ref().map(|i| i.id.as_str()),
                Some("first-id")
            );
            assert_eq!(
                view.editor.read(cx).text(),
                "/plan first\ntyped here\nnext draft"
            );
        });
    }

    #[test]
    fn discard_dispatch_requires_accepted_input_and_never_takes_control() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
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

    #[ev_gui::test]
    fn footer_microphone_follows_the_voice_on_this_session(cx: &mut ev_gui::TestAppContext) {
        use crate::voice::{Voice, VoiceHub};
        use ev_client::{VOICE_LIVE, VoiceFrame, VoiceSignal, VoiceState};
        let hub = cx.new(Voice::offline);
        cx.update(|cx| cx.set_global(VoiceHub(hub.clone())));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("air", "s1", cx);
            view.replayed = true;
            view
        });
        let live = |view: &Entity<SessionView>, cx: &mut ev_gui::VisualTestContext| {
            view.update(cx, |view, cx| {
                view.composer_voice(&cx.entity(), cx).map(|(live, _)| live)
            })
        };
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("composer-voice").is_some());
        assert_eq!(live(&view, cx), Some(false));

        let state = VoiceState {
            status: VOICE_LIVE.into(),
            machine: "air".into(),
            session: "s1".into(),
            ..VoiceState::default()
        };
        hub.update(cx, |v, cx| {
            v.signal(VoiceSignal::Frame(VoiceFrame::State(state)), cx);
        });
        assert_eq!(live(&view, cx), Some(true));
    }
}
