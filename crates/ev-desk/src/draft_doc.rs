//! The composer adapter of the document host: the message draft of a
//! session, edited in the same `ev-edit` editor as a file (issue 855).
//!
//! The draft is local, but it goes through the host's ticket path like a
//! file does, so an answer for a replaced load or a replaced save is
//! dropped the same way. The adapter itself touches nothing: it queues
//! what the host asked ([`Ask`]), and the window, which owns the composer,
//! serves the queue with the field in reach ([`DraftAdapter::serve`]).
//!
//! The draft's version is the composer's draft revision
//! (`TextFieldState::revision`), a number that rises on every change of
//! the field. A save names the revision it was loaded or last saved at; it
//! writes only if the field is still at that revision, and otherwise
//! answers a conflict without touching the field: the editor keeps its
//! text and the composer keeps its newer one. The document is versioned in
//! the host's sense, so a save is never sent, and an answer never taken,
//! without a revision (the host's rule: no revision never means
//! overwrite).
//!
//! Only the text is the draft. The composer's attachment chips are not in
//! the field, so a save never touches them and the revision the conflict
//! check compares moves only with the text.
//!
//! The words are the old viewer's
//! (`144c5067:crates/ev-view-ui/src/editor.rs:298`, `apply_draft`).

use ev_ui::TextFieldState;

use crate::document::{Actions, Adapter, Answer, Loaded, Port, SaveFailure};

/// What a conflict tells the reader: the old viewer's words
/// (`144c5067:crates/ev-view-ui/src/editor.rs:307`).
pub const CONFLICT: &str =
    "The composer changed. Copy your edits before closing; its newer draft was not replaced.";

/// One request the host made, waiting for the composer.
pub enum Ask {
    /// Read the composer's text and revision.
    Load(Port),
    /// Write `text` if the composer is still at `version`.
    Save {
        port: Port,
        text: String,
        version: Option<String>,
    },
}

/// The composer as a document.
#[derive(Default)]
pub struct DraftAdapter {
    asks: Vec<Ask>,
}

impl DraftAdapter {
    /// Whether the host asked for something the composer has not served.
    pub fn waiting(&self) -> bool {
        !self.asks.is_empty()
    }

    /// Drops what the host asked: the caller answered the load itself.
    pub fn discard(&mut self) {
        self.asks.clear();
    }

    /// Answers what the host asked, in order, from the composer's field.
    pub fn serve(&mut self, field: &mut TextFieldState) {
        for ask in self.asks.drain(..) {
            match ask {
                Ask::Load(port) => port.send(Answer::Loaded(Ok(snapshot(field)))),
                Ask::Save {
                    port,
                    text,
                    version,
                } => {
                    let answer = if version.as_deref() == Some(&*field.revision().to_string()) {
                        // text the box already holds is not written: that
                        // would clear its undo, raise its revision and
                        // rewrite the persisted draft (`apply_draft` of
                        // the old viewer skipped it too)
                        if field.text() != text {
                            field.set_text(&text);
                        }
                        Ok(Some(field.revision().to_string()))
                    } else {
                        Err(SaveFailure::Conflict {
                            now: Some(snapshot(field)),
                        })
                    };
                    port.send(Answer::Saved(answer));
                }
            }
        }
    }
}

/// The composer's text and revision, as a load answers them.
pub fn snapshot(field: &TextFieldState) -> Loaded {
    Loaded {
        text: field.text().to_owned(),
        version: Some(field.revision().to_string()),
        head: None,
    }
}

impl Adapter for DraftAdapter {
    /// No extension: the draft is plain text, not a language.
    fn name(&self) -> &'static str {
        "draft"
    }

    fn load(&mut self, port: Port) {
        self.asks.push(Ask::Load(port));
    }

    fn save(&mut self, port: Port, text: String, version: Option<String>) {
        self.asks.push(Ask::Save {
            port,
            text,
            version,
        });
    }

    /// The composer has no control to claim, and its newer text is not a
    /// file to reload: the reader copies the draft and closes.
    fn actions(&self) -> Actions {
        Actions {
            reload: false,
            claim: false,
        }
    }

    fn conflict_notice(&self) -> &'static str {
        CONFLICT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Answered, Host, Phase, Poster, Step};
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{FixedShaper, Shaper};
    use ev_edit::doc::Cx;
    use ev_edit::editor::EditEnv;
    use ev_edit::session::Control;
    use ev_host::{Key, KeyEvent, KeyState, TextEvent};
    use ev_ui::Id;
    use std::sync::{Arc, Mutex};

    type Posted = Arc<Mutex<Vec<(u64, Answer)>>>;

    struct Rig {
        host: Host<DraftAdapter>,
        field: TextFieldState,
        posted: Posted,
    }

    impl Rig {
        fn new(text: &str) -> Self {
            let heap = Arc::new(HeapBlocks::new());
            let env = EditEnv {
                shaper: Arc::new(FixedShaper) as Arc<dyn Shaper>,
                atlas: Atlas::default(),
                arena: Arena::new(heap, 1 << 16),
                waker: None,
            };
            let posted: Posted = Arc::default();
            let sink = Arc::clone(&posted);
            let post: Poster =
                Arc::new(move |ticket, answer| sink.lock().unwrap().push((ticket, answer)));
            let mut field = TextFieldState::new();
            field.set_text(text);
            let mut host = Host::new(DraftAdapter::default(), Id::new("draft"), env, post);
            host.editor_mut().use_draft_words();
            host.start();
            let mut rig = Self {
                host,
                field,
                posted,
            };
            rig.deliver();
            rig
        }

        /// Serves the composer and hands the answers to the host.
        fn deliver(&mut self) -> Vec<Answered> {
            self.host.adapter_mut().serve(&mut self.field);
            let all: Vec<_> = self.posted.lock().unwrap().drain(..).collect();
            all.into_iter()
                .map(|(ticket, answer)| self.host.answer(ticket, answer))
                .collect()
        }

        fn type_text(&mut self, typed: &str) {
            let cx = Cx::default();
            let doc = self.host.editor_mut().document_mut();
            let key = KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i");
            doc.key(&key, &cx);
            doc.text_event(&TextEvent::Commit(typed.into()), &cx);
        }

        /// `:wq`, as the editor asks it.
        fn save(&mut self, close: bool) {
            self.host.editor_mut().apply(if close {
                Control::SaveAndClose
            } else {
                Control::KeepEditing
            });
            if !close {
                self.host.editor_mut().save(false);
            }
            self.host.pump();
        }
    }

    #[test]
    fn a_load_answers_the_composers_text_and_its_revision() {
        let rig = Rig::new("hello\n");
        assert_eq!(rig.host.phase(), &Phase::Ready);
        assert_eq!(rig.host.editor().text(), "hello\n");
        assert!(!rig.host.dirty());
        assert_eq!(
            rig.host.editor().files.version,
            Some(rig.field.revision().to_string())
        );
    }

    #[test]
    fn a_save_writes_the_text_to_the_composer_and_takes_its_new_revision() {
        let mut rig = Rig::new("abc");
        rig.type_text("X");
        rig.save(false);
        assert!(rig.host.saving());
        assert_eq!(rig.deliver(), [Answered::Applied(Step::Stay)]);
        assert_eq!(rig.field.text(), "Xabc");
        assert!(!rig.host.dirty());
        assert_eq!(
            rig.host.editor().files.version,
            Some(rig.field.revision().to_string()),
            "the next save is based on what this one wrote"
        );
        // a second save goes through on the new revision
        rig.type_text("Y");
        rig.save(false);
        rig.deliver();
        assert_eq!(rig.field.text(), "XYabc");
    }

    #[test]
    fn saving_text_the_composer_already_holds_changes_nothing() {
        let mut rig = Rig::new("abc");
        // the reader typed in the box before opening: it has undo steps
        rig.field.insert("!");
        rig.host.start();
        rig.deliver();
        let (revision, steps) = (rig.field.revision(), rig.field.undo_steps());
        assert!(steps > 0);
        rig.save(false);
        rig.deliver();
        assert_eq!(rig.field.revision(), revision, "no change, no new revision");
        assert_eq!(rig.field.undo_steps(), steps, "the box keeps its undo");
        assert!(!rig.host.saving());
        assert!(!rig.host.dirty());
    }

    #[test]
    fn a_save_and_close_closes_when_the_composer_took_the_text() {
        let mut rig = Rig::new("abc");
        rig.type_text("X");
        rig.save(true);
        assert_eq!(rig.deliver(), [Answered::Applied(Step::Close)]);
        assert_eq!(rig.field.text(), "Xabc");
    }

    #[test]
    fn a_composer_that_changed_is_not_overwritten_and_the_draft_is_kept() {
        let mut rig = Rig::new("abc");
        rig.type_text("X");
        // the reader typed in the composer meanwhile
        rig.field.insert("!");
        let newer = rig.field.text().to_owned();
        rig.save(true);
        assert_eq!(rig.deliver(), [Answered::Applied(Step::Stay)]);
        assert_eq!(rig.field.text(), newer, "the newer draft was not replaced");
        assert_eq!(rig.host.editor().text(), "Xabc", "the edits are kept");
        assert!(rig.host.dirty());
        assert_eq!(rig.host.editor().files.notice, CONFLICT);
        let labels: Vec<_> = rig
            .host
            .editor()
            .files
            .recovery_buttons()
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert_eq!(labels, ["Copy draft"]);
    }

    #[test]
    fn a_second_save_after_a_conflict_is_refused_the_same_way() {
        let mut rig = Rig::new("abc");
        rig.type_text("X");
        rig.field.insert("!");
        rig.save(false);
        rig.deliver();
        assert!(rig.host.dirty());
        // the revision only rises: the editor never saves over it
        rig.save(false);
        rig.deliver();
        assert_eq!(rig.field.text(), "abc!");
        assert!(rig.host.dirty());
    }

    #[test]
    fn an_answer_of_a_replaced_load_is_dropped() {
        let mut rig = Rig::new("abc");
        rig.host.start();
        rig.host.start();
        // the first load was superseded: only the newest counts
        let asks = std::mem::take(&mut rig.host.adapter_mut().asks);
        assert_eq!(asks.len(), 2);
        rig.field.set_text("newer");
        rig.host.adapter_mut().asks = asks;
        let answered = rig.deliver();
        assert_eq!(
            answered,
            [Answered::Stale, Answered::Applied(Step::Stay)],
            "the older ticket is dropped"
        );
    }

    #[test]
    fn a_save_without_a_revision_is_never_sent() {
        let mut rig = Rig::new("abc");
        rig.host.editor_mut().files.version = None;
        rig.type_text("X");
        rig.save(false);
        assert!(
            !rig.host.adapter().waiting(),
            "nothing reached the composer"
        );
        assert_eq!(rig.field.text(), "abc");
        assert!(rig.host.dirty());
    }
}
