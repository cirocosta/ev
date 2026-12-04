//! What happens around an open file: loading, saving, closing with unsaved
//! edits, and a file that changed on disk. The editor does no file I/O; this
//! state machine says what the application must do and what the user sees.
//!
//! # Rules
//!
//! - A save sends the whole text with the version the server reported when
//!   the file was loaded ([`SaveRequest`]). The server rejects it when the
//!   file changed on disk since then, so a save never silently overwrites
//!   the agent's edit.
//! - After a failed save the draft stays, and the notice names what to do
//!   ([`FileState::save_failed`]): a conflict, or an unknown outcome, offers
//!   **Copy draft** and **Reload from disk**; another client in control
//!   offers **Take control to save** too.
//! - Closing with unsaved edits does not close: it asks
//!   ([`FileState::close`]) with **Save**, **Discard draft** and **Cancel**,
//!   or, from the draft editor, the words in [`DRAFT_WORDS`]. `:q` with
//!   unsaved edits only says to use `:w` or `:q!`. An edit dismisses the
//!   question. A reload asks the same way.
//! - One operation runs at a time. While a save, load or claim is in
//!   flight, a close or reload says so and waits.
//! - **`:q!` and Discard draft drop the unsaved edits. Nothing keeps a
//!   copy.**
//! - A connection change during an operation makes its outcome unknown: the
//!   draft is kept and the user is told to verify the file.

use crate::buffer::SaveToken;

const SAVING: &str = "Saving...";
const FILE_SAVED: &str = "File saved";

/// What is in flight.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Operation {
    /// Nothing.
    #[default]
    Idle,
    /// A file is being read.
    Load,
    /// A save was sent.
    Save,
    /// Control of the session is being claimed.
    Claim,
}

/// What the user may do when a save cannot proceed normally.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing is offered.
    #[default]
    None,
    /// Copy the draft or reload from disk.
    Available,
    /// Also take control of the session.
    Control,
    /// Copy the draft while the original save still owns its route.
    CopyWhileSaving,
}

/// What a pending question is about.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Discard {
    /// Closing the file.
    Close,
    /// Reloading it from disk.
    Reload,
}

/// The buttons the editor's notice and dialog can show.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// Save, then close.
    SaveAndClose,
    /// Drop the edits and go on.
    Discard,
    /// Stay in the editor.
    KeepEditing,
    /// Read the file again.
    ReloadFromDisk,
    /// Put the draft on the clipboard.
    CopyDraft,
    /// Claim control of the session, then save.
    TakeControl,
}

/// The words of a close question.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Words {
    /// The question.
    pub title: &'static str,
    /// Stay.
    pub keep: &'static str,
    /// Drop the edits.
    pub discard: &'static str,
    /// Save and close.
    pub save: &'static str,
}

/// The file editor's words.
pub const FILE_WORDS: Words = Words {
    title: "Unsaved changes. Save before closing, discard the draft, or cancel.",
    keep: "Cancel",
    discard: "Discard draft",
    save: "Save",
};

/// The draft editor's (Ctrl-G in the composer) words.
pub const DRAFT_WORDS: Words = Words {
    title: "Save changes before closing?",
    keep: "Keep Editing",
    discard: "Discard Changes",
    save: "Save and Close",
};

/// One button of a [`Dialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogButton {
    /// Its label.
    pub label: &'static str,
    /// What it does.
    pub control: Control,
    /// The default action.
    pub primary: bool,
    /// Destroys the user's edits.
    pub danger: bool,
}

/// A question the application hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    /// The question.
    pub title: String,
    /// The buttons, in the order to show them.
    pub buttons: Vec<DialogButton>,
}

/// A save, for the application to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveRequest {
    /// The whole text.
    pub text: String,
    /// The version the server reported when the file was loaded.
    pub version: Option<String>,
    /// Close the editor when the save succeeds.
    pub close: bool,
    /// Pass it back with the outcome; an outcome of an older generation
    /// is dropped.
    pub generation: u64,
    /// Names the saved text for the editor's dirty state.
    pub(crate) token: SaveToken,
    /// The exact buffer state sent, before any subsequent typing.
    pub snapshot: crate::buffer::Snapshot,
    pub revision: u64,
}

/// What a close or reload request comes to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Do it now.
    Proceed,
    /// The question is up; wait for a [`Control`].
    Asked,
    /// Refused; the notice says why.
    Refused,
}

/// The state of the open file around its text.
#[derive(Clone, Debug, Default)]
pub struct FileState {
    /// What the user is told.
    pub notice: String,
    /// What is in flight.
    pub operation: Operation,
    /// What a failure offers.
    pub recovery: Recovery,
    /// The question that is up.
    pub discard: Option<Discard>,
    /// The version of the file as loaded or last saved.
    pub version: Option<String>,
    /// Rises when the file is replaced or the connection changes, so late
    /// outcomes of the old file are dropped.
    pub generation: u64,
    /// Which words the close question uses.
    pub draft_words: bool,
    /// The notice and what it offered before a question replaced them: a
    /// cancelled question gives them back, as the failure is still there.
    asked_over: Option<(String, Recovery)>,
}

impl FileState {
    /// Routine file feedback needs no separate notice or recovery row.
    pub(crate) fn footer_notice(&self) -> Option<&str> {
        (!self.draft_words
            && self.discard.is_none()
            && self.recovery == Recovery::None
            && matches!(
                (self.operation, self.notice.as_str()),
                (Operation::Save, SAVING) | (Operation::Idle, FILE_SAVED)
            ))
        .then_some(self.notice.as_str())
    }

    pub(crate) fn dismiss_saved(&mut self) {
        if self.footer_notice() == Some(FILE_SAVED) {
            self.notice.clear();
        }
    }

    /// The words in use.
    pub fn words(&self) -> Words {
        if self.draft_words {
            DRAFT_WORDS
        } else {
            FILE_WORDS
        }
    }

    /// What a close or a reload says while an operation is out.
    fn busy_words(&self) -> &'static str {
        if self.draft_words {
            "A save is in progress. Wait for it to finish before closing."
        } else {
            "File operation in progress. Wait for it to finish before closing or reloading."
        }
    }

    /// A load started.
    pub fn begin_load(&mut self) {
        self.operation = Operation::Load;
        self.notice = "Loading file...".into();
    }

    /// The file arrived: a fresh state with its version.
    pub fn loaded(&mut self, version: Option<String>) {
        self.version = version;
        self.operation = Operation::Idle;
        self.notice.clear();
        self.recovery = Recovery::None;
        self.discard = None;
        self.generation += 1;
    }

    /// A load failed.
    pub fn load_failed(&mut self, path: &str, error: &str) {
        self.operation = Operation::Idle;
        self.notice =
            format!("Could not open {path}: {error}. Reload to retry the displayed file.");
    }

    /// Starts a save. `None` when one cannot start now: something is in
    /// flight, or the user is composing text (the notice says so).
    pub fn begin_save(&mut self, composing: bool, close: bool) -> Option<(bool, u64)> {
        if self.operation != Operation::Idle {
            return None;
        }
        if composing {
            self.notice = if self.draft_words {
                // the old viewer's words (`144c5067:crates/ev-view/src/draft_editor.rs:210`)
                "Finish text composition before saving the draft."
            } else {
                "Finish text composition before saving the file."
            }
            .into();
            return None;
        }
        self.operation = Operation::Save;
        self.discard = None;
        self.notice = SAVING.into();
        Some((close, self.generation))
    }

    /// A save succeeded. Returns whether to close now: a save-and-close
    /// closes only when no newer edits are waiting.
    pub fn saved(&mut self, version: Option<String>, dirty_now: bool, close: bool) -> bool {
        self.operation = Operation::Idle;
        self.version = version;
        self.recovery = Recovery::None;
        // the old viewer showed no "File saved" for a draft
        self.notice = if self.draft_words {
            String::new()
        } else {
            FILE_SAVED.into()
        };
        if close && dirty_now {
            self.notice =
                "Saved, but newer edits remain unsaved. Save again before closing.".into();
            return false;
        }
        close
    }

    /// A save failed with `code` (the server's, if it gave one) and
    /// `error`. The draft is kept.
    pub fn save_failed(&mut self, code: Option<&str>, error: &str) {
        self.operation = Operation::Idle;
        self.recovery = if code == Some("not_controller") {
            Recovery::Control
        } else {
            Recovery::Available
        };
        let advice = match code {
            Some("not_controller") => "Your draft is kept. Take control before saving again.",
            Some("conflict" | "file_conflict") => {
                "The save conflicted with another change or operation. Your draft is kept. Check the disk version; copy the draft before reloading and reconciling."
            }
            Some("saved_uncertain") => {
                "The file was replaced, but confirmation failed. Your draft is kept. Copy it and verify the disk version before retrying; do not blindly save again."
            }
            None => {
                "The save outcome is unknown. Your draft is kept. Copy it and verify the disk version before retrying."
            }
            _ => {
                "Your draft is kept. Resolve the error before retrying, or copy the draft before reloading."
            }
        };
        self.notice = format!("{}: {error}. {advice}", code.unwrap_or("save failed"));
    }

    /// Control was claimed.
    pub fn claimed(&mut self) {
        self.operation = Operation::Idle;
        self.recovery = Recovery::None;
        self.notice = "Control claimed. Your draft is kept; save when ready.".into();
    }

    /// A verified file route changed, not the loaded document or its version.
    pub fn route_changed(&mut self) {
        if matches!(self.operation, Operation::Load | Operation::Claim)
            || self.recovery == Recovery::Control
        {
            self.operation = Operation::Idle;
            self.recovery = Recovery::None;
            self.notice = "File session changed. Your draft is kept; save when ready.".into();
        }
        if let Some((notice, recovery)) = &mut self.asked_over
            && *recovery == Recovery::Control
        {
            notice.clear();
            *recovery = Recovery::None;
        }
    }

    /// The connection changed: what was in flight has an unknown outcome.
    pub fn connection_changed(&mut self) {
        self.generation += 1;
        self.notice = match self.operation {
            Operation::Save => "Connection changed during save; it may have completed. Kept the draft; verify the remote file before saving again.",
            Operation::Load => "Connection changed while loading. Kept the draft; reload to retry.",
            Operation::Claim => "Connection changed while claiming control; check control before saving.",
            Operation::Idle => "",
        }
        .into();
        self.recovery = if self.operation == Operation::Idle {
            Recovery::None
        } else {
            Recovery::Available
        };
        self.operation = Operation::Idle;
    }

    /// The user asked to close (Cmd-W, a button). With unsaved edits it
    /// asks, and an operation in flight makes it wait.
    pub fn close(&mut self, dirty: bool) -> Outcome {
        self.ask(Discard::Close, dirty)
    }

    /// The user asked to reload from disk.
    pub fn reload(&mut self, dirty: bool) -> Outcome {
        self.ask(Discard::Reload, dirty)
    }

    fn ask(&mut self, what: Discard, dirty: bool) -> Outcome {
        let cancel_load = what == Discard::Close && self.operation == Operation::Load;
        if self.operation != Operation::Idle && !cancel_load {
            self.notice = self.busy_words().into();
            return Outcome::Refused;
        }
        if dirty {
            if self.discard.is_none() {
                self.asked_over = Some((std::mem::take(&mut self.notice), self.recovery));
            }
            self.discard = Some(what);
            self.notice = match what {
                Discard::Close => self.words().title.into(),
                Discard::Reload => {
                    "Unsaved changes. Discard the draft to reload, or cancel.".into()
                }
            };
            return Outcome::Asked;
        }
        self.discard = None;
        Outcome::Proceed
    }

    /// `:q`: closes a clean file; with edits it only says what to type.
    pub fn quit_command(&mut self, dirty: bool) -> Outcome {
        if dirty {
            self.notice = "Unsaved changes. Use :w to save or :q! to discard.".into();
            Outcome::Refused
        } else {
            self.close(false)
        }
    }

    /// `:q!` and Discard draft: closes without asking. The edits are gone.
    pub fn force_close(&mut self) -> Outcome {
        if self.operation != Operation::Idle && self.operation != Operation::Load {
            self.notice = self.busy_words().into();
            return Outcome::Refused;
        }
        self.discard = None;
        Outcome::Proceed
    }

    /// The user kept editing: the question goes away.
    pub fn keep_editing(&mut self) {
        self.discard = None;
        // what the question replaced is still true: a conflict stays
        (self.notice, self.recovery) = self.asked_over.take().unwrap_or_default();
    }

    /// The text changed: a question about unsaved edits is out of date.
    pub fn edited(&mut self) {
        self.discard = None;
    }

    /// The question to host, while one is up.
    pub fn dialog(&self) -> Option<Dialog> {
        let what = self.discard?;
        let words = self.words();
        let mut buttons = Vec::new();
        if what == Discard::Close {
            buttons.push(DialogButton {
                label: words.save,
                control: Control::SaveAndClose,
                primary: true,
                danger: false,
            });
        }
        buttons.push(DialogButton {
            label: words.keep,
            control: Control::KeepEditing,
            primary: false,
            danger: false,
        });
        buttons.push(DialogButton {
            label: words.discard,
            control: Control::Discard,
            primary: false,
            danger: true,
        });
        Some(Dialog {
            title: if self.draft_words {
                words.title.into()
            } else {
                self.notice.clone()
            },
            buttons,
        })
    }

    /// Offers recovery without altering a save that is still in flight.
    pub fn save_route_blocked(&mut self, blocked: bool) {
        if self.operation == Operation::Save {
            if blocked {
                self.recovery = Recovery::CopyWhileSaving;
            } else if self.recovery == Recovery::CopyWhileSaving {
                self.recovery = Recovery::None;
            }
        }
    }

    /// The recovery buttons when no question is up.
    pub fn recovery_buttons(&self) -> Vec<(&'static str, Control)> {
        if self.recovery == Recovery::CopyWhileSaving && self.operation == Operation::Save {
            return vec![("Copy draft", Control::CopyDraft)];
        }
        if self.recovery == Recovery::None
            || self.discard.is_some()
            || self.operation != Operation::Idle
        {
            return Vec::new();
        }
        if self.draft_words {
            // the composer's newer text is not a file to reload, and there
            // is no control to take: the reader copies the draft and closes
            return vec![("Copy draft", Control::CopyDraft)];
        }
        let mut out = vec![
            ("Reload from disk", Control::ReloadFromDisk),
            ("Copy draft", Control::CopyDraft),
        ];
        if self.recovery == Recovery::Control {
            out.push(("Take control to save", Control::TakeControl));
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::assert_is_empty, clippy::format_collect)]
mod tests {
    use super::*;

    #[test]
    fn a_save_sends_the_version_and_succeeds() {
        let mut s = FileState::default();
        s.loaded(Some("v1".into()));
        let (close, generation) = s.begin_save(false, false).unwrap();
        assert!(!close);
        assert_eq!(s.notice, "Saving...");
        assert_eq!(s.operation, Operation::Save);
        // one operation at a time
        assert!(s.begin_save(false, false).is_none());
        assert!(!s.saved(Some("v2".into()), false, false));
        assert_eq!(
            (s.notice.as_str(), s.version.as_deref()),
            ("File saved", Some("v2"))
        );
        assert_eq!(generation, s.generation);
    }

    #[test]
    fn composing_text_blocks_a_save() {
        let mut s = FileState::default();
        assert!(s.begin_save(true, false).is_none());
        assert_eq!(s.notice, "Finish text composition before saving the file.");
        assert_eq!(s.operation, Operation::Idle);
    }

    #[test]
    fn save_and_close_waits_for_newer_edits() {
        let mut s = FileState::default();
        s.begin_save(false, true).unwrap();
        assert!(!s.saved(None, true, true));
        assert_eq!(
            s.notice,
            "Saved, but newer edits remain unsaved. Save again before closing."
        );
        s.begin_save(false, true).unwrap();
        assert!(s.saved(None, false, true));
    }

    #[test]
    fn a_failed_save_keeps_the_draft_and_names_what_to_do() {
        let mut s = FileState::default();
        s.begin_save(false, false).unwrap();
        s.save_failed(Some("conflict"), "the file changed");
        assert!(
            s.notice
                .starts_with("conflict: the file changed. The save conflicted")
        );
        assert_eq!(
            s.recovery_buttons(),
            vec![
                ("Reload from disk", Control::ReloadFromDisk),
                ("Copy draft", Control::CopyDraft)
            ]
        );
        s.save_failed(None, "timeout");
        assert!(
            s.notice
                .starts_with("save failed: timeout. The save outcome is unknown.")
        );
        s.save_failed(Some("not_controller"), "not the controller");
        assert!(s.notice.contains("Take control before saving again."));
        assert_eq!(
            s.recovery_buttons().last(),
            Some(&("Take control to save", Control::TakeControl))
        );
        s.claimed();
        assert!(s.recovery_buttons().is_empty());
        assert_eq!(
            s.notice,
            "Control claimed. Your draft is kept; save when ready."
        );
    }

    #[test]
    fn closing_with_edits_asks_and_the_words_are_the_products() {
        let mut s = FileState::default();
        assert_eq!(s.close(false), Outcome::Proceed);
        assert_eq!(s.close(true), Outcome::Asked);
        assert_eq!(
            s.notice,
            "Unsaved changes. Save before closing, discard the draft, or cancel."
        );
        let d = s.dialog().unwrap();
        let labels: Vec<_> = d.buttons.iter().map(|b| b.label).collect();
        assert_eq!(labels, ["Save", "Cancel", "Discard draft"]);
        assert!(d.buttons[0].primary && d.buttons[2].danger);
        s.keep_editing();
        assert!(s.dialog().is_none() && s.notice.is_empty());
        // an edit dismisses the question
        s.close(true);
        s.edited();
        assert!(s.dialog().is_none());
        // a reload asks, without Save
        assert_eq!(s.reload(true), Outcome::Asked);
        let labels: Vec<_> = s
            .dialog()
            .unwrap()
            .buttons
            .iter()
            .map(|b| b.label)
            .collect();
        assert_eq!(labels, ["Cancel", "Discard draft"]);
        assert_eq!(
            s.notice,
            "Unsaved changes. Discard the draft to reload, or cancel."
        );
    }

    #[test]
    fn the_draft_editor_uses_its_own_words() {
        let mut s = FileState {
            draft_words: true,
            ..FileState::default()
        };
        assert_eq!(s.close(true), Outcome::Asked);
        let d = s.dialog().unwrap();
        assert_eq!(d.title, "Save changes before closing?");
        let labels: Vec<_> = d.buttons.iter().map(|b| b.label).collect();
        assert_eq!(
            labels,
            ["Save and Close", "Keep Editing", "Discard Changes"]
        );
    }

    #[test]
    fn the_draft_editor_offers_only_to_copy_after_a_failed_save() {
        let mut s = FileState {
            draft_words: true,
            ..FileState::default()
        };
        s.recovery = Recovery::Available;
        assert_eq!(s.recovery_buttons(), [("Copy draft", Control::CopyDraft)]);
        s.recovery = Recovery::Control;
        assert_eq!(s.recovery_buttons().len(), 1, "there is no control to take");
        assert!(s.begin_save(true, false).is_none());
        assert_eq!(s.notice, "Finish text composition before saving the draft.");
    }

    #[test]
    fn the_draft_editor_never_says_file() {
        let mut s = FileState {
            draft_words: true,
            ..FileState::default()
        };
        let (_, generation) = s.begin_save(false, false).unwrap();
        let _ = generation;
        assert_eq!(s.close(false), Outcome::Refused);
        assert!(!s.notice.contains("File"), "{}", s.notice);
        assert_eq!(s.force_close(), Outcome::Refused);
        assert!(!s.notice.contains("File"), "{}", s.notice);
        s.saved(Some("v2".into()), false, false);
        assert_eq!(s.notice, "", "a saved draft shows no `File saved`");
    }

    #[test]
    fn quit_commands() {
        let mut s = FileState::default();
        assert_eq!(s.quit_command(true), Outcome::Refused);
        assert_eq!(
            s.notice,
            "Unsaved changes. Use :w to save or :q! to discard."
        );
        assert_eq!(s.quit_command(false), Outcome::Proceed);
        assert_eq!(s.force_close(), Outcome::Proceed);
    }

    #[test]
    fn an_operation_in_flight_holds_back_close_and_reload() {
        let mut s = FileState::default();
        s.begin_save(false, false).unwrap();
        assert_eq!(s.close(true), Outcome::Refused);
        assert_eq!(
            s.notice,
            "File operation in progress. Wait for it to finish before closing or reloading."
        );
        assert_eq!(s.reload(false), Outcome::Refused);
        // a load may be cancelled by closing
        let mut s = FileState::default();
        s.begin_load();
        assert_eq!(s.close(false), Outcome::Proceed);
        assert_eq!(s.reload(false), Outcome::Refused);
    }

    #[test]
    fn a_connection_change_makes_the_outcome_unknown() {
        let mut s = FileState::default();
        s.begin_save(false, false).unwrap();
        let g = s.generation;
        s.connection_changed();
        assert!(
            s.notice
                .starts_with("Connection changed during save; it may have completed.")
        );
        assert_eq!(s.operation, Operation::Idle);
        assert_eq!(s.recovery, Recovery::Available);
        assert_eq!(s.generation, g + 1);
        s.load_failed("a.rs", "gone");
        assert_eq!(
            s.notice,
            "Could not open a.rs: gone. Reload to retry the displayed file."
        );
    }
}
