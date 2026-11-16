//! What the window does with the views that are neither a file nor a
//! terminal: Files, Details and Prompt. Opening one shows it (the view of
//! the same resource, if one is open); closing one shows its owner's
//! conversation again. The lists themselves are in [`views`](crate::views).
//!
//! A view that is not on screen is not declared: it watches nothing, asks
//! nothing and paints nothing. Its state (the tree's open folders, the
//! sections' folds) stays with the session or the view for when it shows.

use std::sync::Arc;

use ev_live::SessionKey;
use ev_ui::{Id, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::details::{self, Context};
use crate::chrome::files;
use crate::chrome::viewmenu::{self, Item};
use crate::views::{Body, FilesView, View};

/// Where the keyboard was before a menu took it, to give it back.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Was {
    None,
    Composer,
    Feed,
}

impl Desk {
    /// The folder `session` works in, as the Files view and the file tabs
    /// name it: the session's own, or its id while the tab is not open to
    /// say.
    pub(crate) fn session_root(&self, session: &SessionKey) -> Arc<str> {
        self.tabs
            .find(session)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| Arc::clone(&tab.data.facts().facts.cwd))
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or_else(|| Arc::clone(&session.id))
    }

    pub(crate) fn push_view(&mut self, owner: &SessionKey, body: Body) -> u64 {
        let serial = self.views.next_serial();
        self.views.list.push(View {
            serial,
            owner: owner.clone(),
            body,
        });
        serial
    }

    /// Opens the Files view of the active session's folder, or shows the
    /// one that is open for that folder.
    pub fn open_files_view(&mut self) {
        let Some(session) = self.active_key().cloned() else {
            return;
        };
        let root = self.session_root(&session);
        let serial = if let Some(serial) = self.views.find_files(&session.machine, &root) {
            // opened again from here: placed after this conversation
            self.views.reparent(serial, &session);
            serial
        } else {
            let body = Body::Files(Box::new(FilesView::new(&session, &root)));
            self.push_view(&session, body)
        };
        self.show_view(serial);
    }

    /// Toggle Details: the Details view of the active session opens, or
    /// shows when it is open; with it on screen, the conversation does.
    pub fn toggle_details(&mut self) {
        let on_screen = self
            .active_key()
            .is_some_and(|key| self.views.details_shown_of(key));
        if on_screen {
            self.show_conversation();
        } else {
            self.open_details_view();
        }
    }

    /// Opens the Details view of the active session, or shows it.
    pub fn open_details_view(&mut self) {
        let Some(session) = self.active_key().cloned() else {
            return;
        };
        let serial = match self.views.find_details(&session) {
            Some(serial) => serial,
            None => self.push_view(&session, Body::Details),
        };
        self.show_view(serial);
    }

    /// Opens the Prompt view of `session` on `page`, replacing the turn
    /// it showed, and shows it.
    pub(crate) fn open_prompt_view(
        &mut self,
        session: &SessionKey,
        page: crate::chrome::prompt::Page,
    ) {
        let serial = match self.views.find_prompt(session) {
            Some(serial) => {
                if let Some(old) = self.views.prompt_of_mut(session) {
                    *old = page;
                }
                serial
            }
            None => self.push_view(session, Body::Prompt(Box::new(page))),
        };
        self.show_view(serial);
    }

    /// Puts the view `serial` on screen, over its owner's conversation.
    pub fn show_view(&mut self, serial: u64) {
        let Some((owner, kind)) = self
            .views
            .get(serial)
            .map(|view| (view.owner.clone(), &view.body))
        else {
            return;
        };
        match kind {
            Body::File(_) => return self.show_file(serial),
            Body::Terminal(_) => return self.show_terminal(serial),
            Body::Files(_)
            | Body::Details
            | Body::Prompt(_)
            | Body::Changes(_)
            | Body::Timeline(_) => {}
        }
        self.set_settings_open(false);
        self.drop_start();
        // the header, the watches and the sync follow the owner
        if let Some(at) = self.tabs.find(&owner) {
            self.tabs.activate(at);
        }
        self.tabs_changed();
        self.views.shown = Some(serial);
        self.sync_watches();
        // the view has the keyboard, not the button that opened it
        self.focus_view = true;
        // a listing shown again is as old as the time it was hidden
        if let Some(session) = self.views.files_view(serial).map(|f| f.session.clone()) {
            self.refresh_files(&session);
        }
        self.again = true;
    }

    /// Closes a Files, Details or Prompt view. When it was on screen, its
    /// owner's conversation is.
    pub fn close_view(&mut self, serial: u64) {
        match self.views.get(serial).map(|view| &view.body) {
            Some(Body::File(_)) => return self.close_file(serial),
            Some(Body::Terminal(_)) => return self.close_terminal(serial),
            Some(_) => {}
            None => return,
        }
        let shown = self.views.shown == Some(serial);
        let owner = self.views.get(serial).map(|view| view.owner.clone());
        self.views.remove(serial);
        if shown {
            self.show_owner(owner.as_ref());
        }
        self.terminals_changed();
        self.again = true;
    }

    /// Shows `owner`'s conversation, or the active one when it is not
    /// open. A conversation that becomes the shown page has the keyboard
    /// in its box (`tabs_changed`), which is where a reader who closed a
    /// view goes on typing.
    pub(crate) fn show_owner(&mut self, owner: Option<&SessionKey>) {
        let at = owner
            .and_then(|key| self.tabs.find(key))
            .or_else(|| self.tabs.active());
        if let Some(at) = at {
            self.activate_tab(at);
        } else {
            self.tabs_changed();
        }
    }

    /// The keys of the conversation (Cmd-L, Cmd-F, Ctrl-G) bring it back
    /// when a view lies over it. Returns whether a conversation is on
    /// screen now: a page that covers it, or no conversation, says no.
    pub(crate) fn show_conversation_first(&mut self) -> bool {
        if self.covered() || self.tabs.active().is_none() {
            return false;
        }
        if self.views.shown.is_some() {
            self.show_conversation();
        }
        true
    }

    /// Shows the conversation under the view on screen.
    pub(crate) fn show_conversation(&mut self) {
        if let Some(at) = self.tabs.active() {
            self.activate_tab(at);
        }
    }

    /// Asks again for the folders the tree of `session` shows: what is on
    /// screen stays until their answers come. A tree that never showed
    /// asks for its root when it first does.
    pub(crate) fn refresh_files(&mut self, session: &SessionKey) {
        let Some(tree) = self.files.get(session) else {
            return;
        };
        for path in tree.visible_if_started() {
            self.list_folder(session, &path);
        }
    }

    /// The Details, Prompt and Files views that go with `session`'s
    /// conversation when it closes: the first two are the session's own;
    /// Files and file tabs are the folder's and stay.
    pub(crate) fn close_session_views(&mut self, session: &SessionKey) {
        let bound: Vec<u64> = self
            .views
            .of(session)
            .filter(|view| {
                matches!(
                    view.body,
                    Body::Details | Body::Prompt(_) | Body::Changes(_) | Body::Timeline(_)
                )
            })
            .map(|view| view.serial)
            .collect();
        for serial in bound {
            self.views.remove(serial);
        }
    }

    /// Declares the view on screen, when it is one of these kinds.
    pub(crate) fn view_page(&mut self, ui: &mut Ui) {
        let Some(serial) = self.views.shown else {
            return;
        };
        match self.views.get(serial).map(|view| &view.body) {
            Some(Body::Files(_)) => self.files_page(ui, serial),
            Some(Body::Details) => self.details_page(ui, serial),
            Some(Body::Prompt(_)) => self.prompt_page(ui, serial),
            Some(Body::Changes(_)) => self.changes_page(ui, serial),
            Some(Body::Timeline(_)) => self.timeline_page(ui, serial),
            _ => {}
        }
    }

    /// Keeps the state of the views that are not on screen.
    pub(crate) fn retain_views(&self, ui: &mut Ui) {
        for view in self.views.iter() {
            if self.views.shown != Some(view.serial)
                && matches!(
                    view.body,
                    Body::Files(_)
                        | Body::Details
                        | Body::Prompt(_)
                        | Body::Changes(_)
                        | Body::Timeline(_)
                )
            {
                ui.retain_scope(Id::new("view").with(view.serial));
            }
        }
    }

    fn files_page(&mut self, ui: &mut Ui, serial: u64) {
        let Some(view) = self.views.files_view(serial) else {
            return;
        };
        let session = view.session.clone();
        let root = Arc::clone(&view.root);
        let location = &view.location;
        let running = self
            .tabs
            .find(&session)
            .and_then(|at| self.tabs.get(at))
            .is_some_and(|tab| tab.data.facts().running);
        let tree = self.files.entry(session.clone()).or_default();
        let (styles, marks) = (&self.styles, &mut self.marks);
        let mut shown = (files::Out::default(), false);
        let grab = std::mem::take(&mut self.focus_view);
        ui.scope(Id::new("view").with(serial), |ui| {
            shown = files::view(ui, styles, marks, tree, location, running, grab);
        });
        let (mut out, refresh) = shown;
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        self.files_out(&session, &mut out, refresh, &root);
    }

    fn details_page(&mut self, ui: &mut Ui, serial: u64) {
        let Some(key) = self.views.get(serial).map(|view| view.owner.clone()) else {
            return;
        };
        let Some(snap) = self
            .tabs
            .find(&key)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| Arc::clone(tab.data.facts()))
        else {
            return;
        };
        let dir = self.wiring.directory().load();
        let now = crate::zone::now((self.clock)());
        let details = self.details.entry(key.clone()).or_default();
        details.list(&dir, &key);
        let cx = Context { key: &key, now };
        let (styles, marks) = (&self.styles, &mut self.marks);
        let mut out = details::Out::default();
        let grab = std::mem::take(&mut self.focus_view);
        ui.scope(Id::new("view").with(serial), |ui| {
            if grab {
                ui.focus(Id::new("details"));
            }
            out = details::show(ui, styles, marks, details, &snap, &cx);
        });
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        self.details_out(ui, &key, &mut out);
    }

    fn prompt_page(&mut self, ui: &mut Ui, serial: u64) {
        let Some(key) = self.views.get(serial).map(|view| view.owner.clone()) else {
            return;
        };
        let styles = &self.styles;
        let Some(page) = self.views.prompt_of_mut(&key) else {
            return;
        };
        ui.scope(Id::new("view").with(serial), |ui| {
            let column = Style::column().size(Sizing::GROW, Sizing::GROW);
            ui.container(Id::new("prompt-page"), &column, |ui| {
                crate::chrome::prompt::show(ui, styles, page);
            });
        });
    }

    /// Whether a view can be opened now: a conversation is open and no
    /// page covers it.
    pub(crate) fn can_open_view(&self) -> bool {
        !self.covered() && self.tabs.active().is_some()
    }

    /// Closes every view and the view menu, so that a pose of the
    /// showcase starts from the conversation alone.
    pub fn clear_views(&mut self) {
        self.view_menu = None;
        self.retire_file_previews();
        self.views.list.clear();
        self.views.shown = None;
        self.again = true;
    }

    /// Opens the view menu with the keyboard on row `cursor`: a
    /// screenshot's pose.
    pub fn stage_view_menu(&mut self, cursor: usize) {
        self.view_menu = None;
        self.toggle_view_menu();
        self.view_menu_cursor.set(cursor);
    }

    /// The "+" of the strip: opens the menu, or closes it.
    pub(crate) fn toggle_view_menu(&mut self) {
        self.again = true;
        if self.view_menu.take().is_some() {
            return;
        }
        if !self.can_open_view() {
            return;
        }
        let key = |id: &str| self.keys.key_of(id).unwrap_or_default();
        let enabled = true;
        self.view_menu_cursor.set(0);
        self.view_menu = Some(vec![
            Item {
                label: "Files",
                key: key("app.explorer"),
                enabled,
            },
            Item {
                label: "Details",
                key: key("app.inspector"),
                enabled,
            },
            Item {
                label: "Changes",
                key: key("app.changes"),
                enabled,
            },
            Item {
                label: "Timeline",
                key: key("app.timeline"),
                enabled,
            },
            Item {
                label: "Terminal",
                key: key("app.terminal"),
                enabled,
            },
        ]);
    }

    /// What the reader did in the view menu this frame.
    pub(crate) fn view_menu_out(&mut self, out: viewmenu::Out) {
        if self.view_menu.is_none() {
            return;
        }
        if out.dismissed {
            self.view_menu = None;
            self.give_back_the_keyboard();
            self.again = true;
            return;
        }
        let Some(pick) = out.pick else {
            return;
        };
        self.view_menu = None;
        // the view that opens takes the keyboard for itself
        self.focus_was = Was::None;
        self.again = true;
        match pick {
            0 => self.open_files_view(),
            1 => self.open_details_view(),
            2 => self.open_changes_view(),
            3 => self.open_timeline_view(),
            _ => self.open_terminal(),
        }
    }

    /// Opens the views the records keep, after the conversations they sit
    /// under: Files by its folder (the folder outlives the conversation),
    /// Details only for a conversation that is open. A kind this version
    /// does not know is kept for the next write. The one that was on
    /// screen shows again, unless a page was asked for.
    pub(crate) fn restore_views(&mut self) {
        let records = std::mem::take(&mut self.restored.views);
        let mut shown = None;
        for record in records {
            let session = SessionKey::new(&record.session.0, &record.session.1);
            let serial = match record.kind.as_str() {
                "files" => {
                    let root: Arc<str> = Arc::from(record.root.as_str());
                    if self.views.find_files(&session.machine, &root).is_some() {
                        continue;
                    }
                    let body = Body::Files(Box::new(FilesView::new(&session, &root)));
                    self.push_view(&session, body)
                }
                "details" if self.tabs.find(&session).is_some() => {
                    if self.views.find_details(&session).is_some() {
                        continue;
                    }
                    self.push_view(&session, Body::Details)
                }
                // a Changes tab comes back with its conversation's, on its
                // first file, as a new one opens
                "changes" if self.tabs.find(&session).is_some() => {
                    if self.views.find_changes(&session).is_some() {
                        continue;
                    }
                    let body = self.new_changes(&session);
                    self.push_view(&session, body)
                }
                // a Timeline tab likewise, unzoomed
                "timeline" if self.tabs.find(&session).is_some() => {
                    if self.views.find_timeline(&session).is_some() {
                        continue;
                    }
                    let body = self.new_timeline(&session);
                    self.push_view(&session, body)
                }
                "details" | "changes" | "timeline" => continue,
                _ => {
                    self.unknown_views.push(record);
                    continue;
                }
            };
            if record.shown {
                shown = Some(serial);
            }
        }
        if let Some(serial) = shown.filter(|_| !self.covered()) {
            self.show_view(serial);
        }
        self.tabs_dirty = true;
    }

    /// The Files and Details views as the records keep them, then the
    /// kinds that are not ours.
    pub(crate) fn open_views(&self) -> Vec<crate::record::workbench::OpenView> {
        use crate::persist::record_key;
        use crate::record::workbench::OpenView;
        let shown = |serial| self.views.shown == Some(serial);
        self.views
            .iter()
            .filter_map(|view| {
                let (session, kind, root) = match &view.body {
                    Body::Files(files) => (&files.session, "files", files.root.to_string()),
                    Body::Details => (&view.owner, "details", String::new()),
                    Body::Changes(_) => (&view.owner, "changes", String::new()),
                    Body::Timeline(_) => (&view.owner, "timeline", String::new()),
                    _ => return None,
                };
                Some(OpenView {
                    session: record_key(session),
                    kind: kind.to_owned(),
                    root,
                    shown: shown(view.serial),
                    extra: std::collections::BTreeMap::new(),
                })
            })
            .chain(self.unknown_views.iter().cloned())
            .collect()
    }

    /// Notes where the keyboard is, when it is in the box or the feed: a
    /// press on the strip's button moves it there, and the menu's close
    /// puts it back.
    pub(crate) fn note_focus(&mut self) {
        let at = self.focused.at;
        if at.is_some() && at == self.focused.composer {
            self.focus_was = Was::Composer;
        } else if at.is_some() && at == self.focused.feed {
            self.focus_was = Was::Feed;
        }
    }

    /// The menu closed: the keyboard goes where it was, and a view that
    /// opens takes it for itself afterwards.
    fn give_back_the_keyboard(&mut self) {
        match std::mem::replace(&mut self.focus_was, Was::None) {
            Was::Composer => self.focus_composer(),
            Was::Feed => self.focus_feed = true,
            Was::None => {}
        }
    }

    /// Opens the context menu of the tab at `entry`, at `at`: its full
    /// title, where it is, and Close.
    fn open_tab_menu(&mut self, entry: crate::views::Entry, at: ev_draw::geom::Point) {
        use crate::chrome::titlebar::TabAction;
        use crate::views::Entry;
        let (title, place, close) = match entry {
            Entry::Tab(index) => {
                let Some(tab) = self.tabs.get(index) else {
                    return;
                };
                let key = tab.key.clone();
                let title = tab.data.label().to_owned();
                let place = format!("{} - {}", self.project_name(&key), key.machine);
                (title, place, TabAction::Close(index))
            }
            Entry::View(serial) => {
                let Some(view) = self.views.get(serial) else {
                    return;
                };
                let close = match view.body {
                    Body::File(_) => TabAction::CloseFile(serial),
                    Body::Terminal(_) => TabAction::CloseTerm(serial),
                    _ => TabAction::CloseView(serial),
                };
                (
                    view.label().to_owned(),
                    view.owner.machine.to_string(),
                    close,
                )
            }
        };
        self.tab_menu = Some(crate::chrome::tabmenu::TabMenu {
            title,
            place,
            close,
            at,
        });
        self.again = true;
    }

    /// The name of the project of `key`: its own, or the nearest
    /// ancestor's, "Unassigned" for none.
    fn project_name(&self, key: &SessionKey) -> String {
        let snap = self.sidebar.snapshot();
        let mut at = snap.session(key);
        for _ in 0..=u32::from(at.map_or(0, |s| s.depth)) {
            let Some(summary) = at else { break };
            if let Some(id) = &summary.project {
                return self
                    .filters
                    .names
                    .binary_search_by(|(k, _)| (**k).cmp(&**id))
                    .map_or_else(
                        |_| "Project unavailable".to_owned(),
                        |n| self.filters.names[n].1.to_string(),
                    );
            }
            at = summary.parent.as_ref().and_then(|p| snap.session(p));
        }
        crate::sidebar::PROJECT.to_owned()
    }

    /// Takes a right click on a tab, and declares the open menu.
    pub(crate) fn tab_menu_frame(&mut self, ui: &mut Ui) {
        use crate::chrome::titlebar::TabAction;
        if let Some(at) = self
            .actions
            .iter()
            .position(|a| matches!(a, TabAction::Context(_)))
            && let TabAction::Context(entry) = self.actions.remove(at)
            && let Some(pointer) = ui.input().pointer
        {
            self.open_tab_menu(entry, pointer);
        }
        let Some(menu) = self.tab_menu.take() else {
            return;
        };
        let out = crate::chrome::tabmenu::menu(ui, &self.styles, &menu);
        if out.close {
            self.actions.push(menu.close);
            self.again = true;
        } else if !out.dismissed {
            self.tab_menu = Some(menu);
        }
    }
}
