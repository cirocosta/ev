//! The composer: reading keys into the draft and painting it under the transcript.
use std::io::{self, Write};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use crossterm::{
    cursor,
    event::{DisableBracketedPaste, EnableBracketedPaste, KeyCode, KeyEvent, KeyModifiers},
    execute, queue,
    terminal::{disable_raw_mode, enable_raw_mode},
};

use super::requests::{Lane, no_session};
use super::{Ui, display_text, editor, feed, history};
use crate::Result;
use unicode_width::UnicodeWidthStr as _;

/// The least time between paints for changes that leave the transcript
/// and the draft alone, such as streamed text; others paint at once.
const FRAME: Duration = Duration::from_millis(16);
const ANSWER_PROMPT: &str = "answer [blank skips]> ";

/// What a handled update asks of the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Paint {
    Unchanged,
    Soon,
    Now,
}

/// Paces composer paints so fast streamed text paints once a frame.
#[derive(Default)]
pub(super) struct Pacer {
    painted: Option<Instant>,
    due: Option<Instant>,
}
impl Pacer {
    /// How long the loop may wait for updates before a paint is due.
    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.due.map(|due| due.saturating_duration_since(now))
    }
    /// Reports whether to paint at `now` after `paint`.
    pub(super) fn paint(&mut self, paint: Paint, now: Instant) -> bool {
        let due = match paint {
            Paint::Unchanged => match self.due {
                Some(due) => due,
                None => return false,
            },
            Paint::Soon => self
                .due
                .unwrap_or_else(|| self.painted.map_or(now, |painted| painted + FRAME)),
            Paint::Now => now,
        };
        if due > now {
            self.due = Some(due);
            return false;
        }
        self.painted = Some(now);
        self.due = None;
        true
    }
}

#[derive(Default, PartialEq, Eq)]
enum Prompt {
    #[default]
    Message,
    Observing,
    Loading,
    Search,
    Files,
    Waiting,
    Approval(String, u64),
    Deciding(String),
    RetryApproval(String, bool, u64),
    Answer {
        id: String,
        part: usize,
    },
}

impl Prompt {
    fn label(&self) -> &'static str {
        match self {
            Self::Message | Self::Observing => "> ",
            Self::Search => "find> ",
            Self::Files => "file> ",
            Self::Loading => "loading> ",
            Self::Waiting => "waiting> ",
            Self::Approval(_, _) => "approve [y/N]> ",
            Self::Deciding(_) => "deciding> ",
            Self::RetryApproval(_, true, _) => "retry yes [Enter]> ",
            Self::RetryApproval(_, false, _) => "retry no [Enter]> ",
            Self::Answer { .. } => ANSWER_PROMPT,
        }
    }
}

/// The last flushed prompt and the oldest read allowed for each action.
#[derive(Default)]
pub(super) struct PaintedPrompt {
    session: u64,
    prompt: Prompt,
    controller: String,
    interrupt_turn: Option<String>,
    send_since: u64,
    queue_since: u64,
    goal_since: u64,
    shell_since: u64,
    picker_since: u64,
    typing_since: u64,
    escape_since: u64,
    pub(super) token: Arc<AtomicU64>,
}

impl PaintedPrompt {
    pub(super) fn draft_changed(&mut self) -> u64 {
        // only the UI publishes tokens. reserve its next paint for the restored text.
        self.send_since = self.token.load(Ordering::Relaxed) + 1;
        self.send_since
    }

    pub(super) fn picker_view_changed(&mut self) {
        self.escape_since = self.draft_changed();
    }

    pub(super) fn picker_changed(&mut self) {
        self.picker_view_changed();
        self.picker_since = self.send_since;
    }

    pub(super) fn picker_cancelled(&mut self) {
        self.picker_changed();
        self.typing_since = self.picker_since;
    }

    pub(super) fn accepts_text(&self, token: u64) -> bool {
        token >= self.typing_since
    }

    pub(super) fn shell_changed(&mut self) {
        self.shell_since = self.token.load(Ordering::Relaxed) + 1;
    }

    pub(super) fn queue_changed(&mut self) {
        self.queue_since = self.token.load(Ordering::Relaxed) + 1;
    }

    pub(super) fn goal_changed(&mut self) {
        self.goal_since = self.token.load(Ordering::Relaxed) + 1;
    }

    fn matches(&self, session: u64, controller: &str, prompt: &Prompt) -> bool {
        self.session == session
            && self.prompt == *prompt
            && (*prompt == Prompt::Loading || self.controller == controller)
    }
}

impl Ui<'_> {
    pub(super) fn columns(&self) -> u16 {
        self.window_size().0
    }

    fn window_size(&self) -> (u16, u16) {
        let (columns, rows) = self
            .window
            .as_ref()
            .and_then(|window| rustix::termios::tcgetwinsize(window).ok())
            .map_or_else(
                || {
                    *self
                        .fallback_size
                        .get_or_init(|| crossterm::terminal::size().unwrap_or((80, 24)))
                },
                |size| (size.ws_col, size.ws_row),
            );
        // a pty with no size set says 0, which would fit no prompt or draft.
        (
            if columns == 0 { 80 } else { columns },
            if rows == 0 { 24 } else { rows },
        )
    }

    pub(super) fn erase_composer(&self, out: &mut impl Write, columns: usize) -> io::Result<()> {
        if let Some(previous) = self.composer.take() {
            let (above, below) = previous.rows_around_cursor(columns);
            write!(out, "\r\x1b[2K")?;
            // erase only live lines. tmux can save a whole-screen erase to history.
            if below > 0 {
                queue!(out, cursor::SavePosition)?;
                for _ in 0..below {
                    write!(out, "\x1b[1B\x1b[2K")?;
                }
                queue!(out, cursor::RestorePosition)?;
            }
            for _ in 0..above {
                write!(out, "\x1b[1A\x1b[2K")?;
            }
        }
        Ok(())
    }

    /// The line above the prompt: streamed text, or what the session is doing.
    #[cfg(test)]
    pub(super) fn status(&self, columns: usize) -> String {
        self.status_and_completion(columns, self.window_size().1).0
    }

    fn prompt_hint(&self, columns: usize) -> Option<String> {
        if let Some(picker) = &self.file_picker {
            return Some(picker.hint(columns).into());
        }
        if let Some(search) = &self.search {
            return Some(search.status(self, columns));
        }
        // what was running is unknown: recovery ends a turn the server lost.
        if self.reconnect == super::Reconnect::Disconnected {
            return Some("[disconnected] ".into());
        }
        if !self.live || self.reconnect == super::Reconnect::Replaying {
            let seq = self.state.last_seq;
            return Some(if seq == 0 {
                "[replaying] ".into()
            } else {
                format!("[replaying · event {seq}] ")
            });
        }
        // local output lookup works while observing or awaiting a decision.
        if !self.transition
            && let Some(hint) = self.recent_output.hint(&self.draft, columns)
        {
            return Some(hint);
        }
        if !self.controls() {
            return None;
        }
        self.approval_hint(columns)
            .or_else(|| self.question_hint(columns))
            .or_else(|| self.shell_hint(columns))
    }

    fn approval_hint(&self, columns: usize) -> Option<String> {
        self.approval.as_ref()?;
        let choices: &[&str] = match self.prompt_destination() {
            Prompt::Deciding(_) => &["Waiting for confirmation", "Deciding"],
            Prompt::RetryApproval(..) => &[
                "Enter retry saved choice  ·  Esc change choice",
                "Enter retry  ·  Esc change",
                "Enter retry",
            ],
            Prompt::Approval(..) if self.draft.is_empty() => &[
                "y + Enter allow  ·  Esc or blank deny",
                "y + Enter allow  ·  Esc deny",
                "Esc deny",
            ],
            Prompt::Approval(..) => match super::replies::approval(&self.draft) {
                Some(true) => &["Enter allow  ·  Esc deny", "Enter allow"],
                Some(false) => &["Enter or Esc deny", "Esc deny"],
                None => &[
                    "Ctrl-X cut draft  ·  Ctrl-Y restore  ·  Esc deny",
                    "Ctrl-X cut draft  ·  Ctrl-Y restore",
                    "Ctrl-X cut draft",
                ],
            },
            _ => return None,
        };
        Some(
            choices
                .iter()
                .copied()
                .find(|s| s.width() <= columns.saturating_sub(3))
                .unwrap_or_default()
                .to_owned(),
        )
    }

    /// The status row and, only if visible, the suffix Right can insert.
    fn status_and_completion(&self, columns: usize, rows: u16) -> (String, Option<&str>) {
        if rows == 1 {
            return (String::new(), None);
        }
        if let Some(hint) = self.prompt_hint(columns) {
            return (hint, None);
        }
        let observing = !self.controls();
        let queued = self.state.queue().len();
        let mut preview = stream_preview(&self.streamed.text, columns, observing, queued);
        if preview.is_empty() && self.voice.here(&self.session.id) {
            preview = stream_preview(&self.voice.partial, columns, observing, queued);
        }
        if preview.is_empty() || !self.background_shells.is_empty() || self.has_images() {
            let mut parts = Vec::new();
            if observing {
                parts.push("observing".to_owned());
            }
            if let Some(edit) = &self.queue_edit {
                parts.push(edit.status().into());
            }
            if queued != 0 {
                parts.push(format!("{queued} queued"));
            }
            let children = self
                .state
                .delegations()
                .iter()
                .filter(|child| !child.paused && !child.terminal())
                .count();
            if children > 0 {
                parts.push(format!("{children} background children"));
            }
            if self.voice.here(&self.session.id) {
                parts.push(self.voice.status(&self.session.id, self.passive));
            }
            if self.planning {
                parts.push(
                    if !self.passive
                        && self
                            .state
                            .planning
                            .as_ref()
                            .is_some_and(|p| p.proposal.is_some())
                        && self.state.planning_switch_ready().is_ok()
                    {
                        "plan presented: /plan show".into()
                    } else {
                        "planning".into()
                    },
                );
            }
            if let Some(goal) = self.state.goal.as_ref()
                && goal.status != ev_protocol::GOAL_CLEARED
            {
                parts.push(format!(
                    "goal {}",
                    super::commands::goal_status_label(&goal.status)
                ));
            }
            // these can run past the width, which must clip nothing shorter.
            if !self.activity.is_empty() && !self.turn.is_empty() {
                parts.push(self.activity.clone());
            }
            if !self.turn.is_empty()
                && let Some(running) = self.tools.running()
            {
                parts.push(running);
            }
            let interruptible = self.interrupt_target().is_some() && self.question.is_none();
            if interruptible && parts.is_empty() && !self.has_images() {
                parts.push("working".into());
            }
            if !parts.is_empty() || !self.background_shells.is_empty() || self.has_images() {
                preview = self.activity_line(&parts, interruptible, columns);
            } else if !self.transition
                && self.turn.is_empty()
                && self.approval.is_none()
                && self.question.is_none()
            {
                if self.draft.starts_with('/') {
                    let (hint, completion) =
                        super::commands::hint(&self.draft, self.draft.at_end(), columns);
                    return (
                        hint,
                        completion.and_then(|name| name.strip_prefix(&*self.draft)),
                    );
                }
                if self.draft.at_end() {
                    return super::skills::hint(&self.state.session.skills, &self.draft, columns);
                }
            }
        }
        (preview, None)
    }

    fn question_hint(&self, columns: usize) -> Option<String> {
        let question = self.question.as_ref()?;
        let total = question.questions.len();
        if self.transition || self.approval.is_some() || total == 0 {
            return None;
        }
        let part = self.replies.len();
        let Some(query) = question.questions.get(part) else {
            return Some("[sending answer]".into());
        };
        let mut hint = if total == 1 {
            "[question]".into()
        } else {
            format!("[question {}/{total}]", part + 1)
        };
        // The short ?> prompt has no room for the skip instruction.
        let keys = if ANSWER_PROMPT.len() * 2 > columns.saturating_sub(1) {
            "  blank skips"
        } else if query.options.is_empty() {
            ""
        } else if query.multiple {
            "  numbers or text"
        } else {
            "  number or text"
        };
        if hint.len() + keys.len() <= columns.saturating_sub(3) {
            hint.push_str(keys);
        }
        Some(hint)
    }

    fn activity_line(&self, parts: &[String], interruptible: bool, columns: usize) -> String {
        let status = display_text(&parts.join("; "));
        let mut preview = if let Some(image) = self.images.label(self.draft.attachments.len()) {
            let status = self.image_activity(image, &status, interruptible, columns);
            format!("[{status}] ")
        } else if self.background_shells.is_empty() {
            format!("[{status}] ")
        } else {
            let budget = columns.saturating_sub(5);
            let key_room = usize::from(interruptible && budget >= 24) * "  Esc interrupt".len();
            let room = budget.saturating_sub(key_room);
            let phase = if status.width() + 3 + self.background_shells.label(0).width() <= room {
                status.as_str()
            } else {
                ""
            };
            let sep = if phase.is_empty() { "" } else { " | " };
            let shells = self
                .background_shells
                .label(room.saturating_sub(phase.width() + sep.len()));
            format!("[{phase}{sep}{shells}] ")
        };
        if interruptible {
            let editing = !self.draft.is_empty() && !self.draft.starts_with('/');
            let keys = " Enter steer  ·  Tab queue  ·  Esc interrupt";
            let room = columns.saturating_sub(3 + preview.width());
            if editing && keys.width() <= room {
                preview.push_str(keys);
            } else if " Esc interrupt".len() <= room {
                preview.push_str(" Esc interrupt");
            }
        }
        preview
    }

    fn image_activity(
        &self,
        mut image: String,
        phase: &str,
        interruptible: bool,
        columns: usize,
    ) -> String {
        // Keep the attachment state and shell count before optional phase text and IDs.
        let budget = columns.saturating_sub(5);
        let shell_count = if self.background_shells.is_empty() {
            0
        } else {
            3 + self.background_shells.label(0).width()
        };
        let essential = image.width() + shell_count;
        let key = " Esc interrupt".len();
        let room = if interruptible && essential + key < budget {
            budget - key - 1
        } else {
            budget
        };
        if !phase.is_empty() && essential + 3 + phase.width() <= room {
            image.push_str(" | ");
            image.push_str(phase);
        }
        if shell_count != 0 && image.width() + shell_count <= room {
            let shells = self.background_shells.label(room - image.width() - 3);
            image.push_str(" | ");
            image.push_str(&shells);
        }
        image
    }

    pub(super) fn attention_waiting(&self) -> bool {
        (self.approval.is_some() || self.question.is_some())
            && (!self.live || self.transition || self.reconnect != super::Reconnect::None)
    }

    fn prompt_destination(&self) -> Prompt {
        if self.file_picker.is_some() {
            return Prompt::Files;
        }
        if self.search.is_some() {
            return Prompt::Search;
        }
        if !self.live {
            return Prompt::Loading;
        }
        if !self.controls() {
            return Prompt::Observing;
        }
        if self.attention_waiting() {
            return Prompt::Waiting;
        }
        if let Some(approval) = &self.approval {
            if self.deciding.as_ref() == Some(&approval.id) {
                return Prompt::Deciding(approval.id.clone());
            }
            if let Some(retry) = self.approval_retry() {
                return Prompt::RetryApproval(
                    approval.id.clone(),
                    retry.approved,
                    self.decision_attempt,
                );
            }
            return Prompt::Approval(approval.id.clone(), self.decision_attempt);
        }
        if let Some(question) = &self.question {
            return Prompt::Answer {
                id: question.id.clone(),
                part: self.replies.len(),
            };
        }
        Prompt::Message
    }

    fn interrupt_target(&self) -> Option<&str> {
        (self.live
            && !self.transition
            && self.reconnect == super::Reconnect::None
            && self.controls()
            && self.approval.is_none()
            && self.file_picker.is_none()
            && self.search.is_none()
            && !self.turn.is_empty())
        .then_some(self.turn.as_str())
    }

    fn record_prompt(&mut self, prompt: Prompt) {
        if !self.draft.shell_painted
            && matches!(prompt, Prompt::Message | Prompt::Observing)
            && super::shell::command(&self.draft).is_some()
        {
            self.draft.shell_painted = true;
            self.painted_prompt.shell_changed();
        }
        let changed = !self
            .painted_prompt
            .matches(self.generation, &self.controller, &prompt);
        let turn = self.interrupt_target();
        let interrupt_changed = self.painted_prompt.interrupt_turn.as_deref() != turn;
        let published = self.painted_prompt.token.load(Ordering::Relaxed);
        if !changed
            && !interrupt_changed
            && self.painted_prompt.send_since <= published
            && self.painted_prompt.shell_since <= published
            && self.painted_prompt.queue_since <= published
            && self.painted_prompt.goal_since <= published
        {
            return;
        }
        let next = published + 1;
        if changed || interrupt_changed {
            self.painted_prompt.interrupt_turn = turn.map(str::to_owned);
            self.painted_prompt.escape_since = next;
        }
        if changed {
            self.painted_prompt.send_since = next;
            self.painted_prompt.session = self.generation;
            self.painted_prompt.controller.clone_from(&self.controller);
            self.painted_prompt.prompt = prompt;
        }
        self.painted_prompt.token.store(next, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn paint_prompt(&mut self) -> u64 {
        self.record_prompt(self.prompt_destination());
        self.painted_prompt.token.load(Ordering::Relaxed)
    }

    pub(super) fn key_read(&mut self, key: KeyEvent, token: u64) -> Result<()> {
        // search handles its own local selection and cancellation. modified Enter
        // inserts a newline in whichever text is being edited.
        let action = match key.code {
            KeyCode::Enter => !key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT),
            KeyCode::Tab | KeyCode::Esc => true,
            _ => false,
        };
        let picker_key = action
            || matches!(
                key.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Left
                    | KeyCode::Right
            )
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('t' | 'c'));
        if !self.painted_prompt.accepts_text(token)
            || picker_key && token < self.painted_prompt.picker_since
        {
            return Ok(());
        }
        if self.composer_shortcut(key, token)? {
            return Ok(());
        }
        if key.code == KeyCode::Enter
            && key.modifiers.is_empty()
            && self
                .search
                .as_ref()
                .is_some_and(|search| token < search.accept_since)
        {
            return Ok(());
        }
        if action && self.search.is_none() {
            let painted = &self.painted_prompt;
            if !painted.matches(
                self.generation,
                &self.controller,
                &self.prompt_destination(),
            ) {
                return Ok(());
            }
            let message_prompt = matches!(painted.prompt, Prompt::Message | Prompt::Observing);
            let steer_command = self.draft.split_whitespace().next() == Some("/steer");
            let message_enter = key.code == KeyCode::Enter
                && (!self.draft.starts_with('/') || self.draft.starts_with("//"));
            let stale_turn = token < painted.escape_since
                || painted.interrupt_turn.as_deref() != self.interrupt_target();
            let stale_shell = message_prompt
                && (!self.draft.shell_painted || token < painted.shell_since)
                && super::shell::command(&self.draft).is_some();
            let stale_goal = token < painted.goal_since
                && self.draft.starts_with('/')
                && self.draft.split_whitespace().next() == Some("/goal")
                && self.draft.split_whitespace().nth(1).is_some();
            let stale_queue_edit =
                token < painted.queue_since && self.draft.split_whitespace().eq(["/queue", "edit"]);
            if key.code == KeyCode::Esc {
                if stale_turn {
                    return Ok(());
                }
            } else if message_prompt && (steer_command || message_enter) && stale_turn
                || stale_shell
                || token < painted.send_since
                || stale_queue_edit
                || stale_goal
            {
                return Ok(());
            }
        }
        self.key(key)
    }

    fn composer_shortcut(&mut self, key: KeyEvent, token: u64) -> Result<bool> {
        let shortcut = (key.code, key.modifiers);
        if !matches!(
            shortcut,
            (KeyCode::Char('g' | 'v'), KeyModifiers::CONTROL)
                | (KeyCode::Char('v'), KeyModifiers::ALT)
        ) {
            return Ok(false);
        }
        let prompt = self.prompt_destination();
        if key.kind == crossterm::event::KeyEventKind::Press
            && !self.transition
            && matches!(prompt, Prompt::Message | Prompt::Observing)
            && self.approval.is_none()
            && self.question.is_none()
            && token >= self.painted_prompt.send_since
            && self
                .painted_prompt
                .matches(self.generation, &self.controller, &prompt)
        {
            match shortcut {
                (KeyCode::Char('g'), _) => self.editor_requested = true,
                (_, KeyModifiers::ALT) => self.remove_draft_image(),
                _ => self.paste_image()?,
            }
        }
        Ok(true)
    }

    pub(super) fn redraw(&mut self) -> Result<()> {
        if !self.tty {
            return Ok(());
        }
        let mut out = self.output.lock();
        let prompt = self.prompt_destination();
        let (columns, rows) = self.window_size();
        let columns = usize::from(columns);
        self.erase_composer(&mut out, columns)?;
        let layout = if let Some(picker) = &self.file_picker {
            picker.layout(columns, rows)
        } else {
            let draft = self
                .search
                .as_ref()
                .map_or(&self.draft, |search| &search.query);
            editor::Layout::new(
                draft,
                prompt.label(),
                &self.status_and_completion(columns, rows).0,
                columns,
                rows,
            )
        };
        if layout.leading_gap {
            write!(out, "\r\n")?;
        }
        if !layout.status.is_empty() {
            write!(out, "{}\r\n", feed::paint(&layout.status, "90", self.color))?;
        }
        if layout.status_gap {
            write!(out, "\r\n")?;
        }
        let accent = match prompt {
            Prompt::Approval(..) | Prompt::RetryApproval(..) | Prompt::Answer { .. } => "1;33",
            _ => "36",
        };
        write!(
            out,
            "{}{}",
            feed::paint(&layout.prompt, accent, self.color),
            layout.draft.replace('\n', "\r\n"),
        )?;
        if let Some((row, col)) = layout.caret {
            let below = layout.draft.bytes().filter(|&b| b == b'\n').count() - row;
            if below > 0 {
                queue!(
                    out,
                    cursor::MoveUp(u16::try_from(below).unwrap_or(u16::MAX))
                )?;
            }
            queue!(
                out,
                cursor::MoveToColumn(u16::try_from(col).unwrap_or(u16::MAX))
            )?;
        } else if layout.after > 0 {
            queue!(
                out,
                cursor::MoveLeft(u16::try_from(layout.after).unwrap_or(u16::MAX))
            )?;
        }
        self.composer.replace(Some(layout.footprint(columns)));
        out.flush()?;
        self.record_prompt(prompt);
        Ok(())
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Result<()> {
        if !matches!(key.code, KeyCode::Enter | KeyCode::Tab) || !key.modifiers.is_empty() {
            self.goal_confirmation = None;
        }
        if self.file_key(key) || self.search_key(key) {
            return Ok(());
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('d') if ctrl && self.draft.is_empty() && !self.has_images() => {
                self.done = true;
            }
            KeyCode::Char('c') if ctrl => {
                if self.draft.is_empty() && !self.has_images() {
                    self.done = true;
                } else {
                    self.draft.clear();
                    self.images = super::images::Images::default();
                }
                self.recalled = self.history.len();
                self.edits.clear();
            }
            KeyCode::Char('z') if ctrl => {
                self.print("")?;
                // the shell would wrap pastes in markers while this is stopped.
                execute!(io::stdout(), DisableBracketedPaste)?;
                disable_raw_mode()?;
                rustix::process::kill_process(
                    rustix::process::getpid(),
                    rustix::process::Signal::TSTP,
                )
                .map_err(std::io::Error::from)?;
                enable_raw_mode()?;
                execute!(io::stdout(), EnableBracketedPaste)?;
            }
            KeyCode::Char('l') if ctrl => {}
            KeyCode::Esc => self.interrupt()?,
            KeyCode::Right
                if key.modifiers.is_empty()
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && self.draft.at_end() =>
            {
                let (columns, rows) = self.window_size();
                if let Some(suffix) = self
                    .status_and_completion(usize::from(columns), rows)
                    .1
                    .map(str::to_owned)
                {
                    self.draft.insert(&suffix);
                }
            }
            KeyCode::Up if self.recalled > 0 => self.recall(self.recalled - 1),
            KeyCode::Down if self.recalled < self.history.len() => self.recall(self.recalled + 1),
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                self.draft.edit_with_cut(key, &mut self.last_cut);
            }
            KeyCode::Enter | KeyCode::Tab => self.finish_draft(key)?,
            _ => {
                self.draft.edit_with_cut(key, &mut self.last_cut);
            }
        }
        Ok(())
    }

    fn finish_draft(&mut self, key: KeyEvent) -> Result<()> {
        let text = self.draft.to_string();
        let images = self.has_images();
        if images
            && text.starts_with('/')
            && !text.starts_with("//")
            && text.split_whitespace().next() != Some("/steer")
        {
            return self.print("ev: remove draft images with Alt-V before running a slash command");
        }
        if !self.passive
            && !images
            && let Some(command) = super::shell::command(&text)
            && (!self.controls() || self.question.is_none() && self.approval.is_none())
        {
            return self.shell_line(
                &text,
                command,
                key.code == KeyCode::Enter
                    && key.modifiers.is_empty()
                    && key.kind == crossterm::event::KeyEventKind::Press,
            );
        }
        if !text.trim().is_empty() || images || self.approval.is_some() || self.question.is_some() {
            let mode = if key.code == KeyCode::Tab {
                "queue"
            } else {
                "steer"
            };
            self.send_line(text, mode)?;
        }
        Ok(())
    }

    fn interrupt(&mut self) -> Result<()> {
        if self.passive {
            return self.refuse_passive_action();
        }
        if !self.controls() {
            return self.print(super::OBSERVING);
        }
        if !self.live || self.transition || self.reconnect != super::Reconnect::None {
            return Ok(());
        }
        if let Some(approval) = &self.approval {
            if self.approval_retry().is_some() {
                self.retry_decision = None;
            } else {
                self.send_decision(
                    ev_protocol::Decision {
                        approval: approval.id.clone(),
                        approved: false,
                        ..Default::default()
                    },
                    false,
                )?;
            }
        } else if let Some(turn) = self.interrupt_target() {
            let turn = turn.to_owned();
            let incarnation = match self.input_guard(None) {
                Ok(guard) => guard,
                Err(error) => return self.print(&format!("ev: cannot safely interrupt: {error}")),
            };
            let fence = self.setup_fence();
            self.action(Lane::Urgent, move |client, id| {
                fence.check()?;
                no_session(client.interrupt_guarded(&id, &turn, &incarnation, false))
            });
        }
        Ok(())
    }

    /// Moves to history line `target`, keeping what this line holds for a
    /// return to it. The line past the newest is the draft before any recall.
    pub(super) fn recall(&mut self, target: usize) {
        if self.images.blocked() {
            return;
        }
        self.goal_confirmation = None;
        self.edits
            .insert(self.recalled, std::mem::take(&mut self.draft));
        self.recalled = target;
        if let Some(draft) = self.edits.remove(&target) {
            self.draft = draft;
            self.draft.shell_painted = false;
        } else if let Some(line) = self.history.get(target) {
            self.draft.set(&line.text);
            self.draft.goal_target.clone_from(&line.goal_target);
        }
    }

    pub(super) fn remember(&mut self, text: &str) {
        self.remember_entry(history::Entry::plain(text.to_owned()));
    }

    pub(super) fn remember_entry(&mut self, entry: history::Entry) {
        self.search = None;
        if !entry.text.is_empty() && self.history.last() != Some(&entry) {
            self.history.push(entry);
            if self.history.len() > history::LIMIT {
                self.history.remove(0);
            }
        }
        self.recalled = self.history.len();
        self.edits.clear();
    }
}

/// Starts within the last 72 scalars at a known grapheme boundary. If a run
/// needs older context (such as regional indicators), skip its uncertain prefix.
fn recent_tail(text: &str) -> &str {
    use unicode_segmentation::GraphemeCursor;
    let mut chars = text.char_indices().rev();
    let Some((cut, _)) = chars.nth(71) else {
        return text;
    };
    let Some((context, _)) = chars.next() else {
        return text;
    };
    let chunk = &text[context..];
    for (offset, _) in text[cut..].char_indices() {
        let at = cut + offset;
        if GraphemeCursor::new(at, text.len(), true).is_boundary(chunk, context) == Ok(true) {
            return &text[at..];
        }
    }
    ""
}

pub(super) fn stream_preview(text: &str, columns: usize, observing: bool, queued: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    let recent = recent_tail(text);
    let tail = recent.trim_end();
    if tail.is_empty() {
        return String::new();
    }
    let line = tail.rsplit('\n').next().unwrap_or_default();
    let line = display_text(line).replace('\t', " ");
    let mut prefix = String::from(if observing { "[observing; " } else { "[" });
    if queued > 0 {
        let count = format!("{queued} queued; ");
        if prefix.len() + count.len() + 8 <= columns {
            prefix.push_str(&count);
        }
    }
    // reserve the two-cell gutter, closing bracket and terminal's last column.
    let mut visible = editor::fit_status_tail(&line, columns, prefix.len() + 4);
    // either the scalar limit or the pane edge can cut into a word. skip
    // the fragment only if most of the preview would remain visible.
    let before = if visible.len() < line.len() {
        &line[..line.len() - visible.len()]
    } else if !tail.contains('\n') {
        &text[..text.len() - recent.len()]
    } else {
        ""
    };
    if !before.is_empty()
        && !before.ends_with(char::is_whitespace)
        && let Some((at, _)) = visible.grapheme_indices(true).find(|(_, g)| *g == " ")
        && visible[..=at].width() <= visible.width() / 3
    {
        visible = &visible[at + 1..];
    }
    format!("{prefix}{visible}] ")
}
