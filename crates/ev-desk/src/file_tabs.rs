//! File tabs: a workspace file open in an `ev-edit` editor, beside the
//! session tabs.
//!
//! A file tab is not a session tab: it has no follow, no feed and no
//! composer, so a frame that shows a session pays nothing for it. The
//! session tabs stay in [`Tabs`](crate::tabs::Tabs); the file tabs are
//! listed after them in the strip, and at most one of all of them is on
//! screen. Which one is [`FileTabs::shown`]: a file's serial, or none when
//! a session tab is.
//!
//! One tab per file: the identity is the machine, the workspace (the
//! session's directory, so two sessions of one workspace share a tab) and
//! the path with its `.` segments removed (an absolute path stays
//! absolute: it is another file than the same words under the workspace,
//! and it is keyed without the workspace, being one file from all of them).
//! A `..` is not collapsed: the server follows links before it applies one.
//! The server does not report the path it resolves a link to, so two names
//! of one file through a link are
//! two tabs: the version check still refuses the second save over the
//! first.
//!
//! The data flows as the rules say: the host's adapter asks the hub, the
//! answer comes back as [`Mail::Document`] with the tab's serial and the
//! request's ticket, and [`Host::answer`] drops what is out of date.

use std::sync::Arc;

use ev_edit::editor::EditEnv;
use ev_live::{Fate, SessionKey};
use ev_ui::{Align, Id, Sizing, Style, Ui};

use crate::app::Desk;
use crate::document::{Answered, Host, Phase, Poster, Step};
use crate::file_doc::FileAdapter;
use crate::record::workbench::OpenFile;
use crate::wiring::Mail;

/// What a claim says when the hub dropped its outcome unread.
const UNKNOWN_CLAIM: &str = "Could not tell whether control was taken: the server's answer was lost. Your draft is kept; check the session's control and try again.";

/// Which file a tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub machine: Arc<str>,
    pub root: Arc<str>,
    pub path: String,
}

/// One open file.
pub struct FileTab {
    /// Names the tab for good, as a session tab's serial does.
    pub serial: u64,
    pub identity: Identity,
    /// The session the file was opened from: its server answers.
    pub session: SessionKey,
    pub host: Host<FileAdapter>,
    /// The file's name, for the strip.
    pub label: String,
    /// What the page says while the editor is not on screen.
    page: String,
    /// The editor takes the keyboard when the tab is next declared.
    focus: bool,
    /// The line the file opens on or was last seen on, from 1 (0: none).
    line: u32,
    /// Restored from the records and not shown since: nothing was asked of
    /// the server yet. The first time it is shown it reads the file.
    unstarted: bool,
}

impl FileTab {
    /// Whether unsaved edits are in the editor.
    pub fn dirty(&self) -> bool {
        self.host.dirty()
    }

    fn describe(&mut self) {
        let path = &self.identity.path;
        self.page = match self.host.phase() {
            Phase::Loading => format!("Loading {path}..."),
            Phase::Unsupported(why) | Phase::Refused(why) => {
                format!("Could not open {path}: {why}")
            }
            Phase::Failed(why) => format!("Could not open {path}: {why}."),
            Phase::Ready => String::new(),
        };
    }
}

/// The open file tabs and which one shows.
#[derive(Default)]
pub struct FileTabs {
    list: Vec<FileTab>,
    serial: u64,
    /// The serial of the tab on screen, if a file is.
    pub shown: Option<u64>,
    /// Tabs whose editors asked to close, applied after the frame. The
    /// flag marks a close a save's answer decided: the keys of the same
    /// frame may have made the buffer dirty since, and then the tab stays.
    closing: Vec<(u64, bool)>,
}

impl FileTabs {
    /// How many file tabs are open.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The tabs, left to right.
    pub fn iter(&self) -> impl Iterator<Item = &FileTab> {
        self.list.iter()
    }

    /// The tab with `serial`.
    pub fn get(&self, serial: u64) -> Option<&FileTab> {
        self.list.iter().find(|tab| tab.serial == serial)
    }

    fn get_mut(&mut self, serial: u64) -> Option<&mut FileTab> {
        self.list.iter_mut().find(|tab| tab.serial == serial)
    }

    /// The tab on screen.
    pub fn shown_tab(&self) -> Option<&FileTab> {
        self.get(self.shown?)
    }

    /// The tab on screen, to change.
    pub fn shown_tab_mut(&mut self) -> Option<&mut FileTab> {
        let serial = self.shown?;
        self.get_mut(serial)
    }

    /// The first file that quitting would lose: it has unsaved edits, or
    /// a save is out whose outcome is not known.
    pub fn first_blocking(&self) -> Option<u64> {
        self.list
            .iter()
            .find(|tab| tab.dirty() || tab.host.saving())
            .map(|tab| tab.serial)
    }
}

/// Which file `path` is on `machine`, for a session whose workspace is
/// `cwd`. An absolute path is the same file from every workspace (the
/// server joins it to the workspace and an absolute path wins), so it is
/// keyed by the machine and the path alone.
///
/// A `..` is left in the path: the server resolves it on the file system
/// after following links, so `a/../b` is `b` only when `a` is no link,
/// which the viewer cannot know. Two spellings of one file stay two tabs;
/// the version check still refuses the second save over the first.
fn identity_of(machine: &Arc<str>, cwd: &Arc<str>, path: String) -> Identity {
    let root = if path.starts_with('/') {
        Arc::from("")
    } else {
        Arc::clone(cwd)
    };
    Identity {
        machine: Arc::clone(machine),
        root,
        path,
    }
}

/// The path without the segments that name nothing. A path that starts
/// at the root keeps its `/`: the server reads `/tmp/x` as that file, not
/// as `tmp/x` of the workspace, so the two are two files and two tabs.
pub fn normalized(path: &str) -> String {
    let rest = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    if path.starts_with('/') && !rest.is_empty() {
        format!("/{rest}")
    } else {
        rest
    }
}

impl Desk {
    /// Opens `path` of the workspace of `session` in a file tab, or shows
    /// the tab it is already in.
    pub(crate) fn open_workspace_file(&mut self, session: &SessionKey, path: &str, line: u32) {
        let path = normalized(path);
        if path.is_empty() {
            return;
        }
        let cwd: Arc<str> = self
            .tabs
            .find(session)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| Arc::clone(&tab.data.snapshot().facts.cwd))
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or_else(|| Arc::clone(&session.id));
        let identity = identity_of(&session.machine, &cwd, path);
        let found = self
            .file_tabs
            .iter()
            .find(|t| t.identity == identity)
            .map(|tab| tab.serial);
        let serial = match found {
            Some(serial) => serial,
            None => self.make_file_tab(session, identity, line, true),
        };
        if line > 0
            && let Some(tab) = self.file_tabs.get_mut(serial)
        {
            tab.line = line;
            if *tab.host.phase() == Phase::Ready {
                tab.host
                    .editor_mut()
                    .document_mut()
                    .goto_line(line as usize);
            } else {
                // still loading: the newer request names where it opens
                tab.host.set_line(line as usize);
            }
        }
        self.show_file(serial);
    }

    /// A tab for `identity`. With `start` it reads the file now; without
    /// (a tab restored from the records) it waits until it is shown, so a
    /// window that opens with many remembered files asks for none.
    fn make_file_tab(
        &mut self,
        session: &SessionKey,
        identity: Identity,
        line: u32,
        start: bool,
    ) -> u64 {
        self.file_tabs.serial += 1;
        let serial = self.file_tabs.serial;
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let post: Poster = Arc::new(move |ticket, answer| {
            inbox.push(Mail::Document(serial, ticket, answer), &waker);
        });
        let adapter = FileAdapter::new(
            self.wiring.hub().file_requests(),
            session.clone(),
            &identity.path,
        );
        let mut host = Host::new(adapter, Id::new("editor"), EditEnv::from(&self.cx), post);
        host.set_line((line as usize).max(1));
        if start {
            host.start();
        }
        let label = identity
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&identity.path)
            .to_owned();
        let mut tab = FileTab {
            serial,
            identity,
            session: session.clone(),
            host,
            label,
            page: String::new(),
            focus: true,
            line,
            unstarted: !start,
        };
        tab.describe();
        self.file_tabs.list.push(tab);
        serial
    }

    /// Opens the file tabs the records remember, in order, without asking
    /// the server for any: a tab reads its file when it is first shown.
    /// The one that was on screen is shown again.
    pub(crate) fn restore_file_tabs(&mut self, files: &[OpenFile]) {
        let mut shown = None;
        for record in files {
            let identity = Identity {
                machine: Arc::from(record.session.0.as_str()),
                root: Arc::from(record.root.as_str()),
                path: normalized(&record.path),
            };
            if identity.path.is_empty() || self.file_tabs.iter().any(|t| t.identity == identity) {
                continue;
            }
            let session = SessionKey::new(&record.session.0, &record.session.1);
            let serial = self.make_file_tab(&session, identity, record.line, false);
            if record.shown {
                shown = Some(serial);
            }
        }
        if let Some(serial) = shown {
            self.show_file(serial);
        }
    }

    /// The file tabs as the records keep them: no text, only which file,
    /// from which session, where the cursor is and whether it is shown.
    pub(crate) fn open_files(&self) -> Vec<OpenFile> {
        self.file_tabs
            .iter()
            .map(|tab| OpenFile {
                session: crate::persist::record_key(&tab.session),
                root: tab.identity.root.to_string(),
                path: tab.identity.path.clone(),
                line: match tab.host.phase() {
                    Phase::Ready => {
                        u32::try_from(tab.host.editor().document().line() + 1).unwrap_or(0)
                    }
                    _ => tab.line,
                },
                shown: self.file_tabs.shown == Some(tab.serial),
                extra: std::collections::BTreeMap::new(),
            })
            .collect()
    }

    /// Puts the file's tab on screen.
    pub(crate) fn show_file(&mut self, serial: u64) {
        let Some(session) = self.file_tabs.get(serial).map(|t| t.session.clone()) else {
            return;
        };
        self.settings_open = false;
        self.start = None;
        // the panel and the header follow the session the file belongs to
        if let Some(at) = self.tabs.find(&session) {
            self.tabs.activate(at);
        }
        self.tabs_changed();
        self.file_tabs.shown = Some(serial);
        if let Some(tab) = self.file_tabs.get_mut(serial) {
            tab.focus = true;
            if std::mem::take(&mut tab.unstarted) {
                tab.host.start();
                tab.describe();
            }
        }
        self.again = true;
    }

    /// An adapter's answer reached the UI thread.
    pub(crate) fn document_answer(
        &mut self,
        serial: u64,
        ticket: u64,
        answer: crate::document::Answer,
    ) {
        let Some(tab) = self.file_tabs.get_mut(serial) else {
            // the tab was closed: nobody asks for this any more
            self.documents_consumed += 1;
            return;
        };
        let answered = tab.host.answer(ticket, answer);
        // what the answer queued (the save a claim retries, a reload) goes
        // out now: a hidden tab is not shown, so nothing else would send it
        let queued = tab.host.pump();
        tab.describe();
        if answered == Answered::Applied(Step::Close) {
            self.file_tabs.closing.push((serial, true));
        } else if queued == Step::Close {
            self.file_tabs.closing.push((serial, false));
        }
        self.documents_consumed += 1;
        self.again = true;
    }

    /// Asks the file's editor to close its tab: it closes at once when
    /// nothing is unsaved and asks otherwise, on the tab itself.
    pub(crate) fn close_file(&mut self, serial: u64) {
        let Some(tab) = self.file_tabs.get_mut(serial) else {
            return;
        };
        if *tab.host.phase() != Phase::Ready {
            // nothing of the reader's is in it
            self.file_tabs.closing.push((serial, false));
            self.again = true;
            return;
        }
        tab.host.editor_mut().request_close();
        if tab.host.pump() == Step::Close {
            self.file_tabs.closing.push((serial, false));
        } else {
            // the question is on the tab: show it
            self.file_tabs.shown = Some(serial);
        }
        self.again = true;
    }

    /// Follows the claims of control that file tabs sent: each ends as
    /// the hub's outcome of its request says, and the tab hears of it as
    /// an answer to its claim. Unknown is neither success nor failure:
    /// the draft stays and the tab says the answer was lost.
    pub(crate) fn settle_file_claims(&mut self) {
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        for tab in &mut self.file_tabs.list {
            let Some(id) = tab.host.adapter().claim_request() else {
                continue;
            };
            let outcome = match requests.fate(&tab.session, id) {
                Fate::Waiting => continue,
                Fate::Accepted => Ok(()),
                Fate::Failed(error) => Err(error.to_string()),
                Fate::Unknown => Err(UNKNOWN_CLAIM.to_owned()),
            };
            hub.acknowledge(&tab.session, id);
            tab.host.adapter_mut().end_claim(outcome);
        }
    }

    /// Removes the tabs that closed this frame.
    pub(crate) fn apply_file_closes(&mut self) {
        for (serial, saved) in std::mem::take(&mut self.file_tabs.closing) {
            if saved
                && let Some(tab) = self.file_tabs.get_mut(serial)
                && tab.dirty()
            {
                // typed after the save was answered: not part of it
                tab.host.editor_mut().files.notice =
                    "Saved, but newer edits remain unsaved. Save again before closing.".into();
                continue;
            }
            self.file_tabs.list.retain(|tab| tab.serial != serial);
            // the strip and the records lose the tab; what else was on
            // screen stays there
            let shown = self.file_tabs.shown.filter(|on| *on != serial);
            self.tabs_changed();
            self.file_tabs.shown = shown;
            self.again = true;
        }
    }

    /// Declares the file on screen: its editor, or what stands in place
    /// of it.
    pub(crate) fn file_page(&mut self, ui: &mut Ui) {
        let Some(serial) = self.file_tabs.shown else {
            return;
        };
        let Some(tab) = self.file_tabs.get_mut(serial) else {
            return;
        };
        // the keyboard goes to the editor once there is one
        let focus = tab.focus && *tab.host.phase() == Phase::Ready;
        if focus {
            tab.focus = false;
        }
        let mut closed = false;
        let mut retry = false;
        let styles = self.styles;
        ui.scope(Id::new("file").with(serial), |ui| {
            let t = ui.theme();
            let (heading, caption) = (t.heading, t.caption);
            let column = Style::column().grow();
            ui.container(Id::new("file-page"), &column, |ui| {
                if *tab.host.phase() == Phase::Ready {
                    if focus {
                        tab.host.editor_mut().request_focus();
                    }
                    closed = tab.host.show(ui) == Step::Close;
                    return;
                }
                let style = Style::column()
                    .grow()
                    .gap(10.0)
                    .align(Align::Center, Align::Center);
                ui.container(Id::new("notice"), &style, |ui| {
                    ui.label(Id::new("what"), &tab.page, &heading, false);
                    if matches!(tab.host.phase(), Phase::Failed(_)) {
                        retry = crate::chrome::start::button(
                            ui,
                            &styles,
                            Id::new("retry"),
                            "Retry",
                            true,
                        );
                    } else if matches!(tab.host.phase(), Phase::Unsupported(_)) {
                        ui.label(
                            Id::new("hint"),
                            "The viewer opens UTF-8 text of at most 1 MB.",
                            &caption,
                            false,
                        );
                    }
                });
                ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(0.0));
            });
        });
        if retry {
            tab.host.start();
            tab.describe();
            self.again = true;
        }
        if closed {
            self.file_tabs.closing.push((serial, false));
            self.again = true;
        }
    }

    /// Keeps the state of the file tabs that are not on screen.
    pub(crate) fn retain_file_tabs(&self, ui: &mut Ui) {
        for tab in self.file_tabs.iter() {
            if self.file_tabs.shown != Some(tab.serial) {
                ui.retain_scope(Id::new("file").with(tab.serial));
            }
        }
    }

    /// Whether the editor on screen asks for a frame.
    pub(crate) fn file_wants_frame(&self) -> bool {
        self.file_tabs
            .shown_tab()
            .is_some_and(|tab| tab.host.editor().wants_frame())
    }

    /// Draws the editor on screen.
    pub(crate) fn paint_file(&mut self, cx: &mut ev_ui::PaintCx) -> bool {
        let Some(tab) = self.file_tabs.shown_tab_mut() else {
            return false;
        };
        if *tab.host.phase() == Phase::Ready {
            tab.host.editor_mut().paint(cx);
        }
        true
    }
}

/// What a screenshot shows of a file tab.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Staged {
    /// The file as loaded, NORMAL mode.
    Normal,
    /// A line typed in INSERT mode: the tab is dirty.
    Insert,
    /// A save that the server refused for a stale version.
    Conflict,
    /// A file the server will not serve as text.
    Binary,
}

impl Desk {
    /// Opens `path` of the active session in a file tab and gives it what
    /// the data plane would, without waiting for it: a screenshot's pose.
    /// The answer the hub sends later is out of date and is dropped.
    pub fn stage_file(&mut self, path: &str, text: &str, staged: Staged) {
        use crate::document::{Answer, LoadFailure, Loaded};
        let Some(session) = self.tabs.active_tab().map(|tab| tab.key.clone()) else {
            return;
        };
        // each pose starts from no file tabs: poses share one window
        self.file_tabs.list.clear();
        self.file_tabs.shown = None;
        self.open_workspace_file(&session, path, 0);
        let Some(tab) = self.file_tabs.shown_tab_mut() else {
            return;
        };
        let answer = if staged == Staged::Binary {
            Answer::Loaded(Err(LoadFailure::Unsupported(
                "file must contain UTF-8 text".into(),
            )))
        } else {
            Answer::Loaded(Ok(Loaded {
                text: text.to_owned(),
                version: Some("v1".into()),
                head: None,
            }))
        };
        // the load just started is the newest ticket
        let ticket = tab.host.newest_ticket();
        tab.host.answer(ticket, answer);
        tab.describe();
        let editor = tab.host.editor_mut();
        if matches!(staged, Staged::Insert | Staged::Conflict) {
            let cx = ev_edit::doc::Cx::default();
            let key = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('i'))
                .with_text("i");
            editor.document_mut().key(&key, &cx);
            let typed = ev_host::TextEvent::Commit("// reviewed\n".into());
            editor.document_mut().text_event(&typed, &cx);
        }
        if staged == Staged::Conflict {
            editor.files.save_failed(Some("conflict"), "");
            editor.files.notice = crate::document::CONFLICT_NOTICE.into();
        }
        self.again = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{identity_of, normalized};
    use std::sync::Arc;

    #[test]
    fn an_absolute_path_is_one_file_from_every_workspace() {
        let machine: Arc<str> = Arc::from("m");
        let (one, two): (Arc<str>, Arc<str>) = (Arc::from("/w/one"), Arc::from("/w/two"));
        let abs = |cwd: &Arc<str>| identity_of(&machine, cwd, "/tmp/x.txt".into());
        assert_eq!(abs(&one), abs(&two));
        let rel = |cwd: &Arc<str>| identity_of(&machine, cwd, "x.txt".into());
        assert_ne!(rel(&one), rel(&two), "a relative path is the workspace's");
        assert_ne!(abs(&one), rel(&one));
    }

    #[test]
    fn dots_and_doubled_slashes_go_and_a_root_stays() {
        assert_eq!(normalized("./a//b/./c.txt"), "a/b/c.txt");
        assert_eq!(normalized("/tmp/x.txt"), "/tmp/x.txt");
        assert_eq!(normalized("//tmp/./x.txt"), "/tmp/x.txt");
        assert_eq!(normalized("tmp/x.txt"), "tmp/x.txt");
        assert_eq!(normalized("/"), "");
        assert_eq!(normalized("./"), "");
    }
}
