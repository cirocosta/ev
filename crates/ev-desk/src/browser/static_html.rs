//! Take one explicit snapshot of the editor into the viewing Mac's browser.
use std::path::Path;
use std::sync::Arc;

use ev_host::{BrowserCommand, BrowserId, MAX_BROWSER_TABS, MAX_STATIC_HTML_BYTES};

use crate::app::Desk;
use crate::document::Phase;
use crate::panes::Resource;
use crate::views::Body;
use crate::wiring::Mail;

use super::BrowserTab;

fn is_html(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

impl Desk {
    /// Return true when HTML owns the Preview command, even if it cannot open.
    pub(crate) fn open_html_preview(&mut self, source: u64) -> bool {
        let Some(tab) = self.views.file(source) else {
            return false;
        };
        if !is_html(&tab.identity.path) {
            return false;
        }
        if *tab.host.phase() != Phase::Ready || tab.pending_route.is_some() {
            return true;
        }
        if !ev_host::native_browser_available() {
            self.notify("HTML preview needs the macOS browser.".to_owned());
            return true;
        }
        if self.native_browsers.html_pending.is_some() {
            self.notify("An HTML snapshot is still preparing.".to_owned());
            return true;
        }
        let Some(origin) = self.panes.placement(Resource::View(source)) else {
            return true;
        };
        let buffer = tab.host.editor().document().buffer();
        if buffer.len() > MAX_STATIC_HTML_BYTES {
            self.notify("HTML snapshot is larger than 512 KiB.".to_owned());
            return true;
        }

        let existing = self.views.list.iter().find_map(|view| {
            matches!(&view.body, Body::Browser(browser) if browser.source_file() == Some(source))
                .then_some(view.serial)
        });
        let live = self
            .native_browsers
            .open
            .iter()
            .filter(|id| Some(id.0) != existing && self.views.get(id.0).is_some())
            .count();
        if live >= MAX_BROWSER_TABS {
            self.notify("Close a browser tab to open another.".to_owned());
            return true;
        }
        let snapshot = buffer.snapshot();
        let owner = self
            .resource_owner(Resource::View(source))
            .cloned()
            .unwrap_or_else(|| tab.session().clone());
        let title = format!("{} (Preview)", tab.label);
        if let Some(serial) = existing {
            self.close_view(serial);
        }
        let body = Body::Browser(Box::new(BrowserTab::static_snapshot(source, title)));
        let serial = self.push_view_in(origin, &owner, body);
        self.native_browsers.open.push(BrowserId(serial));
        self.show_view(serial);

        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        // Keep the slot even if the pane closes while its snapshot is being
        // prepared; an abandoned request cannot create a second queued job.
        self.native_browsers.html_pending = Some(serial);
        self.wiring.hub().compute(
            move || snapshot.slice(0..snapshot.len()).into_owned(),
            move |html| inbox.push(Mail::HtmlPreview(serial, html), &waker),
        );
        true
    }

    pub(crate) fn html_preview_source(&self, serial: u64) -> Option<u64> {
        match &self.views.get(serial)?.body {
            Body::Browser(tab) => tab.source_file(),
            _ => None,
        }
    }

    pub(crate) fn html_preview_answer(&mut self, serial: u64, html: String) {
        if self.native_browsers.html_pending != Some(serial) {
            return;
        }
        self.native_browsers.html_pending = None;
        if let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
            && let Body::Browser(tab) = &mut view.body
            && tab.source_file().is_some()
        {
            tab.command = Some(BrowserCommand::OpenStaticHtml { html });
            self.again = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_html;

    #[test]
    fn only_html_paths_are_dispatched_to_webkit() {
        for path in ["index.html", "dir/report.HTM", "sample.HTML"] {
            assert!(is_html(path), "{path}");
        }
        for path in ["notes.md", "data.json", "index.html.txt", ".html", "html"] {
            assert!(!is_html(path), "{path}");
        }
    }
}
