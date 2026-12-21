//! Views: what the content column shows besides a conversation. A view
//! belongs to the conversation that opened it ([`View::owner`]), sits
//! after it in the strip, and at most one of all of them is on screen:
//! [`Views::shown`], a view's serial, or none when the conversation is.
//!
//! One list holds every kind. The kinds keep their own state and rules in
//! their modules ([`file_tabs`](crate::file_tabs), [`term_tabs`](
//! crate::term_tabs)); this module is the list, the serial and the typed
//! reads the rest of the window uses.

use std::sync::Arc;

use ev_live::SessionKey;

use crate::chrome::transcript;
use crate::file_tabs::FileTab;
use crate::term_tabs::TermTab;
use crate::timeline::TimelineView;

/// What a view is.
pub enum Body {
    /// A workspace file in an editor.
    File(Box<FileTab>),
    /// A read-only companion to a Markdown editor.
    Preview(Box<crate::md_preview_ops::Companion>),
    /// A private browser context on the viewing Mac.
    Browser(Box<crate::browser::BrowserTab>),
    /// A shell the server owns.
    Terminal(Box<TermTab>),
    /// A folder's tree on a machine.
    Files(Box<FilesView>),
    /// The facts and sections of the session that owns the view.
    Details,
    /// The owner's session's journal, and what each request had of it.
    Transcript(Box<transcript::Page>),
    /// Git review of a worktree or pinned commit.
    Review(Box<crate::review::Review>),
    /// Where the owner's session's time went.
    Timeline(Box<TimelineView>),
}

/// What identifies a Files view: a machine and a root directory. The
/// session is the one whose server answers its requests; it is not part of
/// the identity.
pub struct FilesView {
    pub machine: Arc<str>,
    pub root: Arc<str>,
    pub session: SessionKey,
    /// The root directory's name.
    pub label: String,
    /// The machine and the root, which the view's location row shows.
    pub location: String,
    /// Cursor and find belong to this view, not the session's shared tree.
    pub presentation: crate::chrome::files::Presentation,
}

impl FilesView {
    /// A view of `root` on `machine`, asked through `session`.
    pub fn new(session: &SessionKey, root: &Arc<str>) -> Self {
        let name = root.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        // a session whose folder is not known has its id for a root
        let known = !name.is_empty() && **root != *session.id;
        FilesView {
            machine: Arc::clone(&session.machine),
            root: Arc::clone(root),
            session: session.clone(),
            presentation: crate::chrome::files::Presentation::default(),
            label: if known {
                name.to_owned()
            } else {
                "Files".to_owned()
            },
            location: if known {
                format!("{} \u{b7} {root}", session.machine)
            } else {
                session.machine.to_string()
            },
        }
    }
}

impl View {
    /// The words of the view's tab.
    pub fn label(&self) -> &str {
        match &self.body {
            Body::File(tab) => &tab.label,
            Body::Preview(tab) => &tab.label,
            Body::Terminal(tab) => tab.label(),
            Body::Browser(tab) => &tab.title,
            Body::Files(view) => &view.label,
            Body::Details => "Details",
            Body::Transcript(_) => "Transcript",
            Body::Review(review) => &review.label,
            Body::Timeline(_) => "Timeline",
        }
    }
}

/// One open view.
pub struct View {
    /// Names the view for good, as a conversation's serial does.
    pub serial: u64,
    /// The conversation that positions the view in the strip.
    pub owner: SessionKey,
    pub body: Body,
}

/// The open views and which one shows.
#[derive(Default)]
pub struct Views {
    pub(crate) list: Vec<View>,
    pub(crate) serial: u64,
    /// The serial of the view on screen, if one is.
    pub shown: Option<u64>,
    /// Files whose editors asked to close, applied after the frame. The
    /// flag marks a close a save's answer decided: the keys of the same
    /// frame may have made the buffer dirty since, and then the tab stays.
    pub(crate) file_closing: Vec<(u64, bool)>,
    /// Terminals gone from the strip whose close the server has not
    /// answered (see [`term_tabs`](crate::term_tabs)).
    pub(crate) term_closing: Vec<TermTab>,
    /// The terminal on screen went since the window last asked.
    pub(crate) left_shown: bool,
}

impl Views {
    /// How many views are open.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The views in list order.
    pub fn iter(&self) -> impl Iterator<Item = &View> {
        self.list.iter()
    }

    /// The view with `serial`.
    pub fn get(&self, serial: u64) -> Option<&View> {
        self.list.iter().find(|view| view.serial == serial)
    }

    /// The views of `owner`, in the order they were opened.
    pub fn of<'a>(&'a self, owner: &'a SessionKey) -> impl Iterator<Item = &'a View> {
        self.list.iter().filter(move |view| view.owner == *owner)
    }

    /// Places the view after `owner`'s conversation.
    pub(crate) fn reparent(&mut self, serial: u64, owner: &SessionKey) {
        if let Some(view) = self.list.iter_mut().find(|view| view.serial == serial) {
            view.owner = owner.clone();
        }
    }

    /// The next serial.
    pub(crate) fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    pub(crate) fn companion(&self, serial: u64) -> Option<&crate::md_preview_ops::Companion> {
        match &self.get(serial)?.body {
            Body::Preview(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn companion_mut(
        &mut self,
        serial: u64,
    ) -> Option<&mut crate::md_preview_ops::Companion> {
        match &mut self
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?
            .body
        {
            Body::Preview(tab) => Some(tab),
            _ => None,
        }
    }

    /// The retained preview belonging to this view.
    pub fn preview(&self, serial: u64) -> Option<&crate::md_preview::MdPreview> {
        match &self.get(serial)?.body {
            Body::File(tab) if tab.mode.shows_preview() => tab.preview.as_deref(),
            Body::Preview(tab) => tab.preview.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn review_mut(&mut self, serial: u64) -> Option<&mut crate::review::Review> {
        let view = self.list.iter_mut().find(|view| view.serial == serial)?;
        match &mut view.body {
            Body::Review(review) => Some(review),
            _ => None,
        }
    }

    pub(crate) fn preview_mut(&mut self, serial: u64) -> Option<&mut crate::md_preview::MdPreview> {
        match &mut self
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?
            .body
        {
            Body::File(tab) if tab.mode.shows_preview() => tab.preview.as_deref_mut(),
            Body::Preview(tab) => tab.preview.as_deref_mut(),
            _ => None,
        }
    }

    pub(crate) fn previews_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut crate::md_preview::MdPreview> {
        self.list
            .iter_mut()
            .filter_map(|view| match &mut view.body {
                Body::File(tab) => tab.preview.as_deref_mut(),
                Body::Preview(tab) => tab.preview.as_deref_mut(),
                _ => None,
            })
    }

    pub(crate) fn file_iter(&self) -> impl Iterator<Item = &FileTab> {
        self.list.iter().filter_map(|view| match &view.body {
            Body::File(tab) => Some(&**tab),
            _ => None,
        })
    }

    pub(crate) fn file_iter_mut(&mut self) -> impl Iterator<Item = &mut FileTab> {
        self.list
            .iter_mut()
            .filter_map(|view| match &mut view.body {
                Body::File(tab) => Some(&mut **tab),
                _ => None,
            })
    }

    pub(crate) fn file(&self, serial: u64) -> Option<&FileTab> {
        self.file_iter().find(|tab| tab.serial == serial)
    }

    pub(crate) fn file_mut(&mut self, serial: u64) -> Option<&mut FileTab> {
        self.file_iter_mut().find(|tab| tab.serial == serial)
    }

    pub(crate) fn term_iter(&self) -> impl Iterator<Item = &TermTab> {
        self.list.iter().filter_map(|view| match &view.body {
            Body::Terminal(tab) => Some(&**tab),
            _ => None,
        })
    }

    pub(crate) fn term_iter_mut(&mut self) -> impl Iterator<Item = &mut TermTab> {
        self.list
            .iter_mut()
            .filter_map(|view| match &mut view.body {
                Body::Terminal(tab) => Some(&mut **tab),
                _ => None,
            })
    }

    pub(crate) fn term(&self, serial: u64) -> Option<&TermTab> {
        self.term_iter().find(|tab| tab.serial == serial)
    }

    pub(crate) fn term_mut(&mut self, serial: u64) -> Option<&mut TermTab> {
        self.term_iter_mut().find(|tab| tab.serial == serial)
    }

    /// The Files view with `serial`.
    pub fn files_view(&self, serial: u64) -> Option<&FilesView> {
        match &self.get(serial)?.body {
            Body::Files(view) => Some(view),
            _ => None,
        }
    }

    pub(crate) fn files_view_mut(&mut self, serial: u64) -> Option<&mut FilesView> {
        match &mut self
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?
            .body
        {
            Body::Files(view) => Some(view),
            _ => None,
        }
    }

    /// The serial of the Files view for this session and root. Listings
    /// and file clicks use this session, not another session with the same cwd.
    pub fn find_files(&self, session: &SessionKey, root: &str) -> Option<u64> {
        self.list.iter().find_map(|view| match &view.body {
            Body::Files(f) if f.session == *session && *f.root == *root => Some(view.serial),
            _ => None,
        })
    }

    /// The serial of the Details view of `owner`.
    pub fn find_details(&self, owner: &SessionKey) -> Option<u64> {
        self.of(owner)
            .find(|view| matches!(view.body, Body::Details))
            .map(|view| view.serial)
    }

    /// The serial of the Timeline view of `owner`.
    pub fn find_timeline(&self, owner: &SessionKey) -> Option<u64> {
        self.of(owner)
            .find(|view| matches!(view.body, Body::Timeline(_)))
            .map(|view| view.serial)
    }

    /// The Timeline view with `serial`.
    pub fn timeline(&self, serial: u64) -> Option<&TimelineView> {
        match &self.get(serial)?.body {
            Body::Timeline(view) => Some(view),
            _ => None,
        }
    }

    /// The Timeline view with `serial`, to change.
    pub fn timeline_mut(&mut self, serial: u64) -> Option<&mut TimelineView> {
        match &mut self
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?
            .body
        {
            Body::Timeline(view) => Some(view),
            _ => None,
        }
    }

    /// The serial of the Transcript view of `owner`.
    pub fn find_transcript(&self, owner: &SessionKey) -> Option<u64> {
        self.of(owner)
            .find(|view| matches!(view.body, Body::Transcript(_)))
            .map(|view| view.serial)
    }

    /// The Transcript view's page, to read.
    pub fn transcript(&self) -> Option<&transcript::Page> {
        self.list.iter().find_map(|view| match &view.body {
            Body::Transcript(page) => Some(&**page),
            _ => None,
        })
    }

    /// The Transcript page of `owner`, to change.
    pub fn transcript_of_mut(&mut self, owner: &SessionKey) -> Option<&mut transcript::Page> {
        self.list.iter_mut().find_map(|view| match &mut view.body {
            Body::Transcript(page) if view.owner == *owner => Some(&mut **page),
            _ => None,
        })
    }

    /// The Transcript page of view `serial`, to change.
    pub(crate) fn transcript_at_mut(&mut self, serial: u64) -> Option<&mut transcript::Page> {
        match &mut self
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?
            .body
        {
            Body::Transcript(page) => Some(&mut **page),
            _ => None,
        }
    }

    /// Whether the Details view of `owner` is on screen.
    pub fn details_shown_of(&self, owner: &SessionKey) -> bool {
        self.shown
            .and_then(|serial| self.get(serial))
            .is_some_and(|view| view.owner == *owner && matches!(view.body, Body::Details))
    }

    /// Takes the view out of the list.
    pub(crate) fn remove(&mut self, serial: u64) {
        self.list.retain(|view| view.serial != serial);
        if self.shown == Some(serial) {
            self.shown = None;
        }
    }

    /// The file on screen.
    pub fn shown_file(&self) -> Option<&FileTab> {
        self.file(self.shown?)
    }

    /// The file on screen, to change.
    pub fn shown_file_mut(&mut self) -> Option<&mut FileTab> {
        let serial = self.shown?;
        self.file_mut(serial)
    }

    /// The terminal on screen.
    pub fn shown_term(&self) -> Option<&TermTab> {
        self.term(self.shown?)
    }

    /// The terminal on screen, to change.
    pub fn shown_term_mut(&mut self) -> Option<&mut TermTab> {
        let serial = self.shown?;
        self.term_mut(serial)
    }

    /// The first terminal of `owner` that closing its conversation would
    /// leave running or end under the reader: one still connecting or
    /// live. A shell that ended or was lost has nothing to protect.
    pub fn live_terminal_of(&self, owner: &SessionKey) -> Option<u64> {
        self.of(owner)
            .filter_map(|view| match &view.body {
                Body::Terminal(tab) => Some((view.serial, tab)),
                _ => None,
            })
            .find(|(_, tab)| {
                matches!(
                    tab.snapshot().status,
                    ev_live::terminal::Status::Connecting | ev_live::terminal::Status::Live
                )
            })
            .map(|(serial, _)| serial)
    }

    /// The serials of the terminals of `owner`.
    pub fn terms_of(&self, owner: &SessionKey) -> Vec<u64> {
        self.of(owner)
            .filter(|view| matches!(view.body, Body::Terminal(_)))
            .map(|view| view.serial)
            .collect()
    }

    /// Whether a file is on screen.
    pub fn file_shown(&self) -> bool {
        self.shown_file().is_some()
    }

    /// Whether a terminal is on screen.
    pub fn term_shown(&self) -> bool {
        self.shown_term().is_some()
    }
}

/// One place of the strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// The conversation at this index of the tabs.
    Tab(usize),
    /// The view with this serial.
    View(u64),
}

/// The strip, left to right: each conversation followed by the views it
/// opened, in the order they were opened; then the views whose
/// conversation is no longer open (workspace resources outlive it).
pub fn strip<'a, T>(
    tabs: &'a crate::tabs::Tabs<T>,
    views: &'a Views,
) -> impl Iterator<Item = Entry> + 'a {
    tabs.iter()
        .enumerate()
        .flat_map(move |(at, tab)| {
            std::iter::once(Entry::Tab(at))
                .chain(views.of(&tab.key).map(|view| Entry::View(view.serial)))
        })
        .chain(
            views
                .iter()
                .filter(move |view| tabs.find(&view.owner).is_none())
                .map(|view| Entry::View(view.serial)),
        )
}

/// The file views, read as the file tabs were.
pub struct Files<'a> {
    views: &'a Views,
    /// The serial of the file on screen, if a file is.
    pub shown: Option<u64>,
}

impl<'a> Files<'a> {
    pub(crate) fn new(views: &'a Views) -> Self {
        Files {
            views,
            shown: views.shown_file().map(|tab| tab.serial),
        }
    }

    /// How many files are open.
    pub fn len(&self) -> usize {
        self.views.file_iter().count()
    }

    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.views.file_iter().next().is_none()
    }

    /// The files, in the order they were opened.
    pub fn iter(&self) -> impl Iterator<Item = &'a FileTab> {
        self.views.file_iter()
    }

    /// The file with `serial`.
    pub fn get(&self, serial: u64) -> Option<&'a FileTab> {
        self.views.file(serial)
    }

    /// The file on screen.
    pub fn shown_tab(&self) -> Option<&'a FileTab> {
        self.views.shown_file()
    }

    /// Whether a save is out: its outcome is not known yet.
    pub fn any_saving(&self) -> bool {
        self.views.any_file_saving()
    }

    /// The first file that quitting would lose: it has unsaved edits, or
    /// a save is out whose outcome is not known.
    pub fn first_blocking(&self) -> Option<u64> {
        self.views.first_blocking_file()
    }
}

/// The terminal views, read as the terminal tabs were.
pub struct Terms<'a> {
    views: &'a Views,
    /// The serial of the terminal on screen, if a terminal is.
    pub shown: Option<u64>,
}

impl<'a> Terms<'a> {
    pub(crate) fn new(views: &'a Views) -> Self {
        Terms {
            views,
            shown: views.shown_term().map(|tab| tab.serial),
        }
    }

    /// How many terminals are open.
    pub fn len(&self) -> usize {
        self.views.term_iter().count()
    }

    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.views.term_iter().next().is_none()
    }

    /// The terminals, in the order they were opened.
    pub fn iter(&self) -> impl Iterator<Item = &'a TermTab> {
        self.views.term_iter()
    }

    /// The terminal with `serial`.
    pub fn get(&self, serial: u64) -> Option<&'a TermTab> {
        self.views.term(serial)
    }

    /// The terminal on screen.
    pub fn shown_tab(&self) -> Option<&'a TermTab> {
        self.views.shown_term()
    }

    /// Whether the keyboard is in the terminal on screen.
    pub fn grid_focused(&self) -> bool {
        self.shown_tab().is_some_and(TermTab::focused)
    }

    /// The terminals of `session` that are open, oldest first.
    pub fn of(&self, session: &'a SessionKey) -> impl Iterator<Item = &'a TermTab> {
        self.views
            .term_iter()
            .filter(move |tab| tab.session == *session)
    }

    /// The index among the terminals of the one on screen.
    pub fn shown_index(&self) -> Option<usize> {
        let shown = self.shown?;
        self.views.term_iter().position(|tab| tab.serial == shown)
    }

    /// How many closes the window asked of the terminals it holds.
    pub fn closes_asked(&self) -> u64 {
        self.views.term_closes_asked()
    }

    /// Terminals whose close is in flight.
    pub fn closing(&self) -> usize {
        self.views.term_closing.len()
    }
}
