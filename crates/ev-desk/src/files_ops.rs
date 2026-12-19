//! What the Files tab asks of the data plane and how the answers reach
//! its tree: folders are listed on demand, and Files asks for Git status
//! when it exposes a listing whose badges were deferred.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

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
        if let Some(local) = &mut self.local {
            local.explorer.input(cx, target, event);
        } else if let Some(crate::panes::Resource::View(serial)) = self.command_resource()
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
        if refresh {
            self.refresh_files(key);
        } else {
            for path in out.revalidate.drain(..) {
                self.refresh_folder(key, &path);
            }
        }
        for path in out.load.drain(..) {
            self.list_folder(key, &path);
        }
        for (path, ticket, route) in out.status.drain(..) {
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            let reply = Asked {
                key: key.clone(),
                ticket,
            };
            let at = path.clone();
            self.wiring
                .hub()
                .file_status_for_listing(key, &path, route, move |answer| {
                    inbox.push(Mail::Status(reply, at, answer), &waker);
                });
        }
        if let Some(path) = out.file.take() {
            if crate::file_tabs::is_raster_path(&path) {
                let route = self.hub().document_image_route(&key.machine);
                if out.file_route.as_ref().is_some_and(|listing| {
                    !route.as_ref().is_some_and(|route| listing.matches(route))
                }) {
                    self.notify("The machine connection changed. Refresh the folder.".into());
                    return;
                }
                self.open_workspace_picture(key, root, &crate::file_tabs::normalized(&path), route);
            } else {
                self.open_workspace_file_as_in(origin, key, root, &path, 0, false);
            }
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
        self.request_folder(key, path, refresh, false);
    }

    pub(crate) fn list_picker_folder(&mut self, key: &SessionKey, path: &str) -> Option<u64> {
        self.request_folder(key, path, false, true)
    }

    fn request_folder(
        &mut self,
        key: &SessionKey,
        path: &str,
        refresh: bool,
        picker: bool,
    ) -> Option<u64> {
        let tree = self.files.entry(key.clone()).or_default();
        let (ticket, generation) = if picker {
            tree.ask_picker(path)
        } else {
            tree.ask(path, refresh)
        }?;
        self.dispatch_folder(key, path, ticket, generation);
        Some(ticket)
    }

    fn retry_folder(&mut self, key: &SessionKey, path: &str) -> bool {
        // The workbench's visibility snapshot can predate a tab switch.
        let shown = self.local.is_some()
            || self.panes.selected().any(|resource| {
                let crate::panes::Resource::View(serial) = resource else {
                    return false;
                };
                self.views
                    .files_view(serial)
                    .is_some_and(|view| &view.session == key)
                    && self.resource_visible(resource)
            });
        let Some(tree) = self.files.get_mut(key) else {
            return false;
        };
        if shown && tree.wants_retry(path) {
            if let Some((ticket, generation)) = tree.retry(path) {
                self.dispatch_folder(key, path, ticket, generation);
            }
            false
        } else {
            tree.defer_retry(path);
            self.again = true;
            true // refill the bounded picker crawl if it needs this folder
        }
    }

    fn dispatch_folder(
        &self,
        key: &SessionKey,
        path: &str,
        ticket: u64,
        generation: Arc<AtomicU64>,
    ) {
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
    pub(crate) fn listing(
        &mut self,
        asked: &Asked,
        path: &str,
        answer: FolderRead,
        now: ev_host::Time,
    ) -> bool {
        let key = &asked.key;
        let dispatched_refresh = answer.dispatched_refresh();
        let route = answer.route();
        let answer = answer.take_current();
        let refused = matches!(&answer, Some(Err(ev_live::RequestError::Failed(why))) if &**why == "too many file requests");
        let retry = (answer.is_none() || refused)
            && self
                .files
                .get_mut(key)
                .is_some_and(|tree| tree.forget_picker(path, asked.ticket));
        let refill = self.picker_crawl.finish(asked.ticket, retry, now);
        if retry {
            self.again = true;
            return refill;
        }
        let Some(tree) = self.files.get_mut(key) else {
            return refill;
        };
        let Some(answer) = answer else {
            return (tree.discard_request(path, asked.ticket) && self.retry_folder(key, path))
                || refill;
        };
        match tree.listed(
            path,
            asked.ticket,
            dispatched_refresh,
            answer.map_err(|error| error.to_string()),
        ) {
            Listed::Stale => {}
            Listed::Refresh => return self.retry_folder(key, path) || refill,
            Listed::Kept => {
                if refused {
                    tree.forget_refused(path);
                }
                return refill || refused;
            }
            Listed::Applied => {
                if refused {
                    tree.forget_refused(path);
                } else {
                    tree.listing_route(path, route);
                }
                self.again = true;
                return refill || refused;
            }
        }
        refill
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
