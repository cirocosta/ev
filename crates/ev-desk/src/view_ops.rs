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
        self.push_view_in(self.panes.command(), owner, body)
    }

    pub(crate) fn push_view_in(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        body: Body,
    ) -> u64 {
        let serial = self.add_view(owner, body);
        self.register_view_in(origin, serial);
        serial
    }

    fn push_companion_view(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        body: Body,
    ) -> u64 {
        let serial = self.add_view(owner, body);
        self.place_new_companion(origin, serial);
        serial
    }

    pub(crate) fn add_view(&mut self, owner: &SessionKey, body: Body) -> u64 {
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
        let serial = if let Some(serial) = self.views.find_files(&session, &root) {
            serial
        } else {
            let body = Body::Files(Box::new(FilesView::new(&session, &root)));
            self.push_companion_view(self.panes.command(), &session, body)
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
            None => self.push_companion_view(self.panes.command(), &session, Body::Details),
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
        let serial = if let Some(serial) = self.views.find_prompt(session) {
            if let Some(old) = self.views.prompt_of_mut(session) {
                *old = page;
            }
            serial
        } else {
            let origin = self
                .tabs
                .find(session)
                .and_then(|at| self.tabs.get(at))
                .and_then(|tab| {
                    self.panes
                        .placement(crate::panes::Resource::Session(tab.serial))
                })
                .unwrap_or(self.panes.command());
            self.push_view_in(origin, session, Body::Prompt(Box::new(page)))
        };
        self.show_view(serial);
    }

    /// Puts the view `serial` on screen, over its owner's conversation.
    pub fn show_view(&mut self, serial: u64) {
        let Some(kind) = self.views.get(serial).map(|view| &view.body) else {
            return;
        };
        match kind {
            Body::File(_) => return self.show_file(serial),
            Body::Terminal(_) => return self.show_terminal(serial),
            Body::Files(_)
            | Body::Details
            | Body::Prompt(_)
            | Body::Review(_)
            | Body::Browser(_)
            | Body::Preview(_)
            | Body::Timeline(_) => {}
        }
        self.drop_start();
        self.select_resource(crate::panes::Resource::View(serial));
        self.tabs_changed();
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
        let source = self.html_preview_source(serial);
        let focused = self.command_resource() == Some(crate::panes::Resource::View(serial));
        match self.views.get(serial).map(|view| &view.body) {
            Some(Body::File(_)) => return self.close_file(serial),
            Some(Body::Preview(_)) => {
                let source = self.preview_source(serial);
                self.remove_preview_tab(serial);
                if focused && let Some(source) = source {
                    self.show_file(source);
                }
                return;
            }
            Some(Body::Terminal(_)) => return self.close_terminal(serial),
            Some(_) => {}
            None => return,
        }
        let owner = self
            .views
            .get(serial)
            .and_then(|view| (!matches!(view.body, Body::Review(_))).then(|| view.owner.clone()));
        self.views.remove(serial);
        self.forget_view(serial, owner.as_ref());
        if focused && let Some(source) = source {
            self.show_file(source);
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
        let Some(tree) = self.files.get_mut(session) else {
            return;
        };
        for path in tree.refresh_paths() {
            self.refresh_folder(session, &path);
        }
    }

    /// The Details, Prompt and Files views that go with `session`'s
    /// conversation when it closes: the first two are the session's own;
    /// Files, file tabs, and previews are the folder's and stay.
    pub(crate) fn close_session_views(&mut self, session: &SessionKey) {
        let bound: Vec<u64> = self
            .views
            .of(session)
            .filter(|view| {
                matches!(
                    view.body,
                    Body::Details | Body::Prompt(_) | Body::Timeline(_) | Body::Browser(_)
                )
            })
            .map(|view| view.serial)
            .collect();
        for serial in bound {
            self.views.remove(serial);
            self.panes.remove(crate::panes::Resource::View(serial));
        }
    }

    /// Declares the view on screen, when it is one of these kinds.
    pub(crate) fn view_page(&mut self, ui: &mut Ui, serial: u64) {
        match self.views.get(serial).map(|view| &view.body) {
            Some(Body::Files(_)) => self.files_page(ui, serial),
            Some(Body::Details) => self.details_page(ui, serial),
            Some(Body::Prompt(_)) => self.prompt_page(ui, serial),
            Some(Body::Timeline(_)) => self.timeline_page(ui, serial),
            Some(Body::Browser(_)) => self.browser_page(ui, serial),
            _ => {}
        }
    }

    fn files_page(&mut self, ui: &mut Ui, serial: u64) {
        let grab = self.command_resource() == Some(crate::panes::Resource::View(serial))
            && std::mem::take(&mut self.focus_view);

        let Some(view) = self.views.files_view_mut(serial) else {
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
        let (styles, marks, floats) = (&self.styles, &mut self.marks, &mut self.float_marks);
        let mut shown = (files::Out::default(), false);
        ui.scope(Id::new("view").with(serial), |ui| {
            shown = files::view(
                ui,
                styles,
                marks,
                tree,
                &mut view.presentation,
                floats,
                location,
                running,
                grab,
            );
        });
        let (mut out, refresh) = shown;
        crate::icons::clip_view_marks(&mut self.mark_clips, self.marks.len(), out.marks);
        if let Some(origin) = self.panes.placement(crate::panes::Resource::View(serial)) {
            self.files_out(origin, &session, &mut out, refresh, &root);
        }
    }

    fn details_page(&mut self, ui: &mut Ui, serial: u64) {
        let grab = self.command_resource() == Some(crate::panes::Resource::View(serial))
            && std::mem::take(&mut self.focus_view);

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
        let pending = snap.facts.goal.as_ref().and_then(|goal| {
            snap.live_incarnation()?;
            let binding = details
                .shown_goal
                .as_ref()
                .map(|(_, witness)| &witness.binding)
                .filter(|binding| binding.observed(&snap) && binding.incarnation().is_some())
                .cloned()
                .unwrap_or_else(|| self.wiring.hub().submit_binding(&key));
            (binding.observed(&snap) && binding.incarnation().is_some()).then(|| {
                details::GoalWitness {
                    goal: Arc::clone(goal),
                    running: snap.running,
                    binding,
                }
            })
        });
        let shown = details
            .shown_goal
            .as_ref()
            .filter(|(shown, _)| *shown == serial)
            .map(|(_, witness)| witness.clone());
        let cx = Context {
            key: &key,
            now,
            serial,
        };
        let (styles, marks) = (&self.styles, &mut self.marks);
        let mut out = details::Out::default();
        ui.scope(Id::new("view").with(serial), |ui| {
            if grab {
                ui.focus(Id::new("details"));
            }
            out = details::show(ui, styles, marks, details, &snap, shown.as_ref(), &cx);
        });
        details.pending_goal = Some((serial, pending));
        crate::icons::clip_view_marks(&mut self.mark_clips, self.marks.len(), out.marks);
        self.details_out(ui, serial, &key, &snap, &mut out);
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
        !self.covered() && self.active_key().is_some()
    }

    /// Closes every view and the view menu, so that a pose of the
    /// showcase starts from the conversation alone.
    pub fn clear_views(&mut self) {
        self.view_menu = None;
        self.retire_file_previews();
        self.views.list.clear();
        self.reconcile_panes();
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
        self.toggle_view_menu_at(self.panes.command());
    }

    pub(crate) fn toggle_view_menu_at(&mut self, origin: crate::panes::PaneId) {
        self.again = true;
        if self.view_menu.take().is_some() {
            return;
        }
        if !self.can_open_view() {
            return;
        }
        let Some(resource) = self
            .panes
            .pane(origin)
            .and_then(crate::panes::Pane::selected)
        else {
            return;
        };
        self.view_menu_origin = Some((origin, resource));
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
                enabled: self
                    .resource_owner(resource)
                    .is_some_and(|owner| self.repository_review_root(owner).is_some()),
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
        #[cfg(target_os = "macos")]
        if ev_host::native_browser_available()
            && let Some(items) = &mut self.view_menu
        {
            items.push(Item {
                label: "Browser",
                key: String::new(),
                enabled,
            });
        }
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
        let Some((origin, resource)) = self.view_menu_origin.take() else {
            return;
        };
        let Some(owner) = self.resource_owner(resource).cloned().filter(|_| {
            self.panes
                .pane(origin)
                .is_some_and(|pane| pane.selected() == Some(resource))
        }) else {
            return;
        };
        self.open_view_in(origin, &owner, pick);
    }

    pub(crate) fn open_view_in(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        choice: usize,
    ) {
        self.open_view(origin, owner, choice, true);
    }

    /// The title editor returns to its origin without adding a pane.
    pub(crate) fn open_rename_details(&mut self, origin: crate::panes::PaneId, owner: &SessionKey) {
        self.open_view(origin, owner, 1, false);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn open_browser_in(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        url: &str,
    ) {
        if !ev_host::native_browser_available() {
            return;
        }
        let existing = self
            .views
            .of(owner)
            .find(|view| matches!(&view.body, Body::Browser(tab) if tab.source_file().is_none()))
            .map(|view| view.serial);
        let serial = if let Some(serial) = existing {
            serial
        } else {
            if self.native_browsers.open.len() >= ev_host::MAX_BROWSER_TABS {
                self.notify("Close a browser tab to open another.".to_owned());
                return;
            }
            let body = Body::Browser(Box::new(crate::browser::BrowserTab::at(url)));
            let serial = self.push_companion_view(origin, owner, body);
            self.native_browsers.open.push(ev_host::BrowserId(serial));
            serial
        };
        self.show_view(serial);
    }

    fn open_view(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        choice: usize,
        beside: bool,
    ) {
        if self.panes.pane(origin).is_none() || self.covered() {
            return;
        }
        if choice == 2 {
            self.open_repository_review(origin, owner);
            return;
        }
        #[cfg(target_os = "macos")]
        if choice == 5 && ev_host::native_browser_available() {
            self.open_browser_in(origin, owner, ev_host::BROWSER_BLANK_URL);
            return;
        }
        if choice == 4 {
            self.open_terminal_in(origin, owner, false);
            return;
        }
        if choice > 3 {
            return;
        }
        let root = self.session_root(owner);
        let existing = match choice {
            0 => self.views.find_files(owner, &root),
            1 => self.views.find_details(owner),
            _ => self.views.find_timeline(owner),
        };
        let serial = if let Some(serial) = existing {
            serial
        } else {
            if choice == 1 && self.tabs.find(owner).is_none() {
                let resource = self.ensure_tab(owner);
                self.panes.insert_after(origin, resource, None);
            }
            match choice {
                0 => self.push_companion_view(
                    origin,
                    owner,
                    Body::Files(Box::new(FilesView::new(owner, &root))),
                ),
                1 if beside => self.push_companion_view(origin, owner, Body::Details),
                1 => self.push_view_in(origin, owner, Body::Details),
                _ => self.push_view_in(origin, owner, self.new_timeline(owner)),
            }
        };
        self.show_view(serial);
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
                    if self.views.find_files(&session, &root).is_some() {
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
    /// title, where it is, and the actions for that tab.
    fn open_tab_menu(&mut self, entry: crate::panes::Resource, at: ev_draw::geom::Point) {
        use crate::chrome::tabmenu::{CopyPath, TabMenu};
        use crate::panes::Resource;
        let (title, place, copy_path) = match entry {
            // Home's and Settings' tabs have nothing to copy or reveal
            Resource::Page(_) => return,
            Resource::Session(serial) => {
                let Some(tab) = self
                    .tabs
                    .find_serial(serial)
                    .and_then(|at| self.tabs.get(at))
                else {
                    return;
                };
                let key = tab.key.clone();
                let title = tab.data.label().to_owned();
                let place = format!("{} - {}", self.project_name(&key), key.machine);
                (title, place, CopyPath::NotFile)
            }
            Resource::View(serial) => {
                let Some(view) = self.views.get(serial) else {
                    return;
                };
                let copy_path = match &view.body {
                    Body::File(tab) => tab
                        .identity
                        .absolute_path()
                        .map_or(CopyPath::Unavailable, CopyPath::Available),
                    _ => CopyPath::NotFile,
                };
                (
                    view.label().to_owned(),
                    view.owner.machine.to_string(),
                    copy_path,
                )
            }
        };
        self.tab_menu = Some(TabMenu {
            title,
            place,
            copy_path,
            target: entry,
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
        if let Some(order) = out.copy
            && let crate::chrome::tabmenu::CopyPath::Available(path) = &menu.copy_path
        {
            ui.clipboard_set_at(path, order);
            self.again = true;
        } else if out.close {
            self.actions.push(TabAction::Close(menu.target));
            self.again = true;
        } else if !out.dismissed {
            self.tab_menu = Some(menu);
        }
    }
}
