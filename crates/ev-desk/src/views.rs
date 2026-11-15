//! Views: what the content column shows besides a conversation. A view
//! belongs to the conversation that opened it ([`View::owner`]), sits
//! after it in the strip, and at most one of all of them is on screen:
//! [`Views::shown`], a view's serial, or none when the conversation is.
//!
//! One list holds every kind. The kinds keep their own state and rules in
//! their modules ([`file_tabs`](crate::file_tabs), [`term_tabs`](
//! crate::term_tabs)); this module is the list, the serial and the typed
//! reads the rest of the window uses.

use ev_live::SessionKey;

use crate::file_tabs::FileTab;
use crate::term_tabs::TermTab;

/// What a view is.
pub enum Body {
    /// A workspace file in an editor.
    File(Box<FileTab>),
    /// A shell the server owns.
    Terminal(Box<TermTab>),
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

    /// The next serial.
    pub(crate) fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    pub(crate) fn file_iter(&self) -> impl Iterator<Item = &FileTab> {
        self.list.iter().filter_map(|view| match &view.body {
            Body::File(tab) => Some(&**tab),
            Body::Terminal(_) => None,
        })
    }

    pub(crate) fn file_iter_mut(&mut self) -> impl Iterator<Item = &mut FileTab> {
        self.list
            .iter_mut()
            .filter_map(|view| match &mut view.body {
                Body::File(tab) => Some(&mut **tab),
                Body::Terminal(_) => None,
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
            Body::File(_) => None,
        })
    }

    pub(crate) fn term_iter_mut(&mut self) -> impl Iterator<Item = &mut TermTab> {
        self.list
            .iter_mut()
            .filter_map(|view| match &mut view.body {
                Body::Terminal(tab) => Some(&mut **tab),
                Body::File(_) => None,
            })
    }

    pub(crate) fn term(&self, serial: u64) -> Option<&TermTab> {
        self.term_iter().find(|tab| tab.serial == serial)
    }

    pub(crate) fn term_mut(&mut self, serial: u64) -> Option<&mut TermTab> {
        self.term_iter_mut().find(|tab| tab.serial == serial)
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

    /// Whether a file is on screen.
    pub fn file_shown(&self) -> bool {
        self.shown_file().is_some()
    }

    /// Whether a terminal is on screen.
    pub fn term_shown(&self) -> bool {
        self.shown_term().is_some()
    }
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
