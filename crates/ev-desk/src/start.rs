//! Starting a session: Home (the message box), the directory page, and
//! the wait while the server prepares the session.
//!
//! Opening a page creates nothing on a server. The request goes out when
//! the reader sends the first message from Home, or chooses "Start
//! without a project" or "Start in directory". It is one request under
//! one id: a retry after a failure asks again under the same id, so a
//! lost answer cannot start two sessions, and a corrected directory is a
//! new start with a new id. While the request runs the page takes the
//! first message; on success the session opens in a tab and the message
//! goes out as its first input. Nothing here deletes what a server made.

use ev_client::Create;
use ev_live::{Command, SessionKey, SubmitMode};
use ev_ui::{TextFieldState, Ui};

use crate::app::Desk;
use crate::chrome::empty;
use crate::chrome::start::{self, DirectoryFacts, NO_SERVER, PrepFacts};
use crate::wiring::Mail;

/// What the directory page says of a path it will not send.
pub const BAD_PATH: &str = "Enter an absolute path, or one under ~, on the selected machine.";

/// Which page.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// "What would you like to do?" over a message box.
    Home,
    /// Machine, "Start without a project", a directory.
    Directory,
}

/// A session the server is asked for.
pub(crate) struct Prep {
    /// The id of the request, which a retry keeps.
    pub id: String,
    pub machine: String,
    pub title: String,
    pub create: Create,
    /// Why the server did not start it.
    pub failed: Option<String>,
    /// The first message and its input id, sent once the session opens.
    pub first: Option<(String, String)>,
}

/// The page that replaces the conversation.
pub(crate) struct Start {
    pub kind: Kind,
    /// The Home box, and the first-message box while a session starts.
    pub message: TextFieldState,
    pub path: TextFieldState,
    /// The machine chosen on the directory page, by name.
    pub machine: Option<String>,
    pub error: Option<String>,
    /// The path the error was about: another one clears it.
    pub errant: String,
    pub focus: bool,
    pub prep: Option<Prep>,
}

impl Start {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            message: TextFieldState::new(),
            path: TextFieldState::new(),
            machine: None,
            error: None,
            errant: String::new(),
            focus: true,
            prep: None,
        }
    }
}

/// A directory path as the form checks it: lexically, since the
/// directory is on another machine. A leading `~` is that machine's home,
/// which its server resolves.
pub fn check_path(path: &str) -> Result<(), &'static str> {
    let home = path == "~" || path.starts_with("~/");
    if path.trim().is_empty() || !(home || std::path::Path::new(path).is_absolute()) {
        return Err(BAD_PATH);
    }
    Ok(())
}

/// The last part of a path, for a title.
fn base_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

impl Desk {
    /// Whether a page covers the conversation: Settings, or a page that
    /// starts a session.
    pub(crate) fn covered(&self) -> bool {
        self.settings_open || self.start.is_some()
    }

    /// Whether the active conversation's feed is what the page shows:
    /// no page covers it and no file or terminal view lies over it.
    pub fn conversation_shown(&self) -> bool {
        !self.covered() && self.views.shown.is_none()
    }

    /// Shows Home (Cmd-N, New, Go > Home). Creates nothing.
    pub fn open_home(&mut self) {
        self.show_start(Kind::Home);
    }

    /// Shows the directory page (Cmd-Shift-N, More > New in directory).
    pub fn open_directory_page(&mut self) {
        self.show_start(Kind::Directory);
    }

    /// Whether a page that starts a session shows, and which.
    pub fn start_page(&self) -> Option<&'static str> {
        self.start.as_ref().map(|s| match (&s.prep, s.kind) {
            (Some(_), _) => "starting",
            (None, Kind::Home) => "home",
            (None, Kind::Directory) => "directory",
        })
    }

    /// Why the server did not start the session the page waits for, when
    /// it refused.
    pub fn start_failure(&self) -> Option<&str> {
        self.start.as_ref()?.prep.as_ref()?.failed.as_deref()
    }

    /// "Start without a project" on the card: a General session on the
    /// default machine, at once.
    pub(crate) fn start_general(&mut self) {
        self.open_directory_page();
        self.begin_directory(true);
    }

    fn show_start(&mut self, kind: Kind) {
        self.settings_open = false;
        // the page one is on keeps its words: a second press changes nothing
        if self.start.as_ref().is_none_or(|s| s.kind != kind) {
            self.drop_start();
            let mut page = Start::new(kind);
            // what was typed and not sent when a page was put away
            let kept = match kind {
                Kind::Home => &self.start_kept.0,
                Kind::Directory => &self.start_kept.1,
            };
            if !kept.is_empty() {
                let field = match kind {
                    Kind::Home => &mut page.message,
                    Kind::Directory => &mut page.path,
                };
                field.set_text(kept);
            }
            self.start = Some(page);
        } else if let Some(start) = &mut self.start {
            start.focus = true;
        }
        self.leave_page();
    }

    /// Puts the page away: the conversation shows again.
    pub(crate) fn close_start(&mut self) {
        if self.start.is_some() {
            self.drop_start();
            self.leave_page();
        }
    }

    /// Takes the page away, keeping the words typed on it until they are
    /// sent or cleared: the page that opens next has them. A page that is
    /// waiting on the server was sent, so it keeps nothing.
    pub(crate) fn drop_start(&mut self) {
        let Some(start) = self.start.take() else {
            return;
        };
        self.keep_start_text(&start);
    }

    fn keep_start_text(&mut self, start: &Start) {
        if start.prep.is_some() {
            return;
        }
        match start.kind {
            Kind::Home => start.message.text().clone_into(&mut self.start_kept.0),
            Kind::Directory => start.path.text().clone_into(&mut self.start_kept.1),
        }
    }

    fn leave_page(&mut self) {
        self.again = true;
        self.sync_watches();
    }

    /// The machine a new session runs on: the one chosen in the sidebar's
    /// filter, the only one there is, the local one, or the first that
    /// answers.
    fn default_machine(&self) -> Option<String> {
        if let Some(machine) = &self.filters.machine {
            return Some(machine.clone());
        }
        if let Some(only) = self.only_machine() {
            return Some(only.to_string());
        }
        let names = || self.side_machines.iter().map(|(name, _)| name);
        names()
            .find(|name| *name == "local")
            .or_else(|| names().next())
            .cloned()
    }

    /// The project the sidebar's filter carries, when it names one.
    fn filtered_project(&self) -> Option<String> {
        self.filters.project.clone().filter(|p| !p.is_empty())
    }

    /// Asks for a General session from Home with `text` as its first
    /// message.
    fn begin_home(&mut self, text: String) {
        let Some(machine) = self.default_machine() else {
            self.notify(NO_SERVER.to_owned());
            return;
        };
        let create = Create {
            id: ev_client::new_input_id(),
            general: true,
            project_id: self.filtered_project(),
            ..Create::default()
        };
        let title = format!("New General session on {machine}");
        let first = Some((text, ev_client::new_input_id()));
        self.begin(machine, create, title, first);
    }

    /// Asks for a session from the directory page: General, or in the
    /// directory the field holds.
    fn begin_directory(&mut self, general: bool) {
        let Some(start) = &mut self.start else {
            return;
        };
        let machine = start.machine.clone();
        let path = start.path.text().to_owned();
        let Some(machine) = machine.or_else(|| self.default_machine()) else {
            self.set_start_error(NO_SERVER.to_owned());
            return;
        };
        let (create, title) = if general {
            let create = Create {
                id: ev_client::new_input_id(),
                general: true,
                project_id: self.filtered_project(),
                ..Create::default()
            };
            (create, format!("New General session on {machine}"))
        } else if let Err(why) = check_path(&path) {
            self.set_start_error(why.to_owned());
            return;
        } else {
            let create = Create {
                id: ev_client::new_input_id(),
                cwd: path.clone(),
                project_id: self.filtered_project(),
                ..Create::default()
            };
            let title = format!("New session in {} on {machine}", base_name(&path));
            (create, title)
        };
        self.begin(machine, create, title, None);
    }

    fn set_start_error(&mut self, why: String) {
        if let Some(start) = &mut self.start {
            start.errant = start.path.text().to_owned();
            start.error = Some(why);
            start.focus = true;
        }
        self.again = true;
    }

    fn begin(
        &mut self,
        machine: String,
        create: Create,
        title: String,
        first: Option<(String, String)>,
    ) {
        let prep = Prep {
            id: create.id.clone(),
            machine,
            title,
            create,
            failed: None,
            first,
        };
        let kind = self.start.as_ref().map_or(Kind::Home, |s| s.kind);
        // sent: nothing is kept for the next page
        match kind {
            Kind::Home => self.start_kept.0.clear(),
            Kind::Directory => self.start_kept.1.clear(),
        }
        let start = self.start.get_or_insert_with(|| Start::new(kind));
        // what was typed in the box is the first message already
        start.message = TextFieldState::new();
        start.prep = Some(prep);
        self.send_prep();
        self.leave_page();
    }

    /// Sends the request of the page's session.
    fn send_prep(&mut self) {
        let Some(prep) = self.start.as_mut().and_then(|s| s.prep.as_mut()) else {
            return;
        };
        prep.failed = None;
        let (id, machine, create) = (prep.id.clone(), prep.machine.clone(), prep.create.clone());
        let (inbox, waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring
            .hub()
            .create_session(&machine, create, move |answer| {
                let answer = answer.map_err(|e| e.to_string());
                inbox.push(Mail::Created(id, answer), &waker);
            });
        self.again = true;
    }

    /// The server's answer to a start. One for a page the reader left is
    /// dropped: the session it made shows in the sidebar.
    pub(crate) fn created(&mut self, id: &str, answer: Result<SessionKey, String>) {
        let Some(start) = &mut self.start else {
            return;
        };
        let Some(prep) = start.prep.as_mut().filter(|p| p.id == id) else {
            return;
        };
        match answer {
            Ok(key) => {
                let first = prep.first.take();
                self.start = None;
                self.open_session(&key);
                if let Some((text, id)) = first {
                    // the tab's follow opened with the session
                    let mode = SubmitMode::Queue;
                    self.wiring.hub().request(
                        &key,
                        Command::Submit {
                            text,
                            id,
                            mode,
                            attachments: Vec::new(),
                        },
                    );
                }
            }
            Err(why) => {
                prep.failed = Some(format!("Could not start the session: {why}"));
                self.again = true;
            }
        }
    }

    /// Declares the page that starts a session, and applies what the
    /// reader did on it.
    pub(crate) fn declare_start(&mut self, ui: &mut Ui) {
        let Some(mut start) = self.start.take() else {
            return;
        };
        let mut keep = true;
        if let Some(prep) = &start.prep {
            let queued = prep.first.as_ref().map(|(text, _)| text.as_str());
            let facts = PrepFacts {
                title: &prep.title,
                failed: prep.failed.as_deref(),
                queued,
                takes_message: start.kind == Kind::Home,
            };
            let out = start::preparing(ui, &self.styles, &facts, &mut start.message);
            let text = start.message.text().trim().to_owned();
            if out.submitted
                && !text.is_empty()
                && let Some(prep) = &mut start.prep
            {
                prep.first = Some((text, ev_client::new_input_id()));
            }
            if out.retry {
                self.start = Some(start);
                self.send_prep();
                return;
            }
            if out.cancel {
                // back to the page that asked; the first message stays in
                // its box
                if let Some(prep) = start.prep.take()
                    && let Some((text, _)) = prep.first
                {
                    start.message.set_text(&text);
                }
            }
        } else if start.kind == Kind::Home {
            let machine = self.only_machine();
            let page = empty::Facts {
                height: ui.input().size.h,
                any_sessions: self.sidebar.snapshot().total > 0,
                machine: machine.as_deref(),
            };
            let out = empty::home(
                ui,
                &self.styles,
                &page,
                &mut start.message,
                &mut start.focus,
            );
            if out.submitted {
                let text = start.message.text().trim().to_owned();
                self.start = Some(start);
                self.begin_home(text);
                return;
            }
            keep = !out.escaped;
        } else {
            let machines = self.side_machines.clone();
            let chosen = start.machine.clone().or_else(|| self.default_machine());
            let facts = DirectoryFacts {
                machines: &machines,
                chosen: chosen.as_deref(),
                error: start.error.as_deref(),
            };
            let out = start::directory(ui, &self.styles, &facts, &mut start.path, &mut start.focus);
            if out.changed && start.error.is_some() && start.path.text() != start.errant {
                start.error = None;
                self.again = true;
            }
            if let Some(machine) = out.machine {
                self.again = true;
                start.machine = Some(machine);
                start.error = None;
                start.focus = true;
            }
            if out.clear {
                self.again = true;
                start.path.clear();
                start.error = None;
                start.focus = true;
            }
            keep = !out.escaped;
            if out.general || out.directory {
                self.start = Some(start);
                self.begin_directory(out.general);
                return;
            }
        }
        if keep {
            self.start = Some(start);
        } else {
            // Escape in the page's own field: it goes, its words stay
            self.keep_start_text(&start);
            self.leave_page();
        }
    }
}
