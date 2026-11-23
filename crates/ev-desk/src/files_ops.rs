//! What the Files tab asks of the data plane and how the answers reach
//! its tree: folders are listed when they are opened, a listing that has
//! no git status is followed by a status request, and a click on a file
//! says what cannot open yet.

use std::sync::Arc;

use ev_live::{DirectoryStatus, FolderRead, SessionKey};

use crate::app::Desk;
use crate::chrome::files::{Listed, Out};
use crate::wiring::{Asked, Mail};

impl Desk {
    pub(crate) fn files_input(
        &mut self,
        cx: &mut ev_ui::EventCx,
        target: Option<ev_ui::Id>,
        event: &ev_host::Event,
    ) {
        if self.covered() || self.expansion.blocked() {
            return;
        }
        if let Some(crate::panes::Resource::View(serial)) = self.command_resource()
            && let Some(view) = self.views.files_view_mut(serial)
        {
            view.presentation.input(cx, target, event);
        }
    }

    /// Applies what the reader did in the Files tab of the session `key`.
    pub(crate) fn files_out(
        &mut self,
        origin: crate::panes::PaneId,
        key: &SessionKey,
        out: &mut Out,
        refresh: bool,
        root: &Arc<str>,
    ) {
        let mut paths = std::mem::take(&mut out.load);
        if refresh && let Some(tree) = self.files.get(key) {
            // the root and the open folders again: what is on screen
            // stays until their answers come
            paths = tree.visible();
        }
        for path in paths {
            self.ask_folder(key, &path, refresh);
        }
        if let Some(path) = out.file.take() {
            self.open_workspace_file_as_in(origin, key, root, &path, 0, false);
        }
    }

    /// Asks for one folder's listing.
    pub(crate) fn list_folder(&mut self, key: &SessionKey, path: &str) {
        self.ask_folder(key, path, false);
    }

    pub(crate) fn refresh_folder(&mut self, key: &SessionKey, path: &str) {
        self.ask_folder(key, path, true);
    }

    fn ask_folder(&mut self, key: &SessionKey, path: &str, refresh: bool) {
        let Some((ticket, generation)) = self
            .files
            .entry(key.clone())
            .or_default()
            .ask(path, refresh)
        else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let (reply, at) = (
            Asked {
                key: key.clone(),
                ticket,
            },
            path.to_owned(),
        );
        self.wiring
            .hub()
            .list_dir_routed(key, path, generation, move |answer| {
                inbox.push(Mail::Listing(reply, at, answer), &waker);
            });
    }

    /// A folder's listing came back.
    pub(crate) fn listing(&mut self, asked: &Asked, path: &str, answer: FolderRead) {
        let key = &asked.key;
        let Some(tree) = self.files.get_mut(key) else {
            return;
        };
        let dispatched_refresh = answer.dispatched_refresh();
        let route = answer.route();
        let Some(answer) = answer.take_current() else {
            if tree.discard_request(path, asked.ticket) {
                self.list_folder(key, path);
            }
            return;
        };
        match tree.listed(
            path,
            asked.ticket,
            dispatched_refresh,
            answer.map_err(|error| error.to_string()),
        ) {
            Listed::Stale => return,
            Listed::Refresh => return self.list_folder(key, path),
            Listed::Applied => {}
        }
        if tree.wants_status(path) {
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            let (reply, at) = (asked.clone(), path.to_owned());
            self.wiring
                .hub()
                .file_status_for_listing(key, path, route, move |answer| {
                    inbox.push(Mail::Status(reply, at, answer), &waker);
                });
        }
        self.again = true;
    }

    /// The git status of a folder's names came back: a failure leaves
    /// the names without badges.
    pub(crate) fn git_status(
        &mut self,
        asked: &Asked,
        path: &str,
        answer: FolderRead<Arc<DirectoryStatus>>,
    ) {
        if let (Some(tree), Some(Ok(status))) =
            (self.files.get_mut(&asked.key), answer.take_current())
        {
            tree.statused(path, asked.ticket, &status);
            self.again = true;
        }
    }
}
