//! Take one explicit snapshot of the editor into the viewing Mac's browser.
use std::path::Path;
use std::sync::Arc;

use ev_edit::doc::Document;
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

fn prepare_html(document: &Document) -> Option<impl FnOnce() -> String + use<>> {
    let buffer = document.buffer();
    let final_eol = document.final_eol();
    if buffer.len() + final_eol.len() > MAX_STATIC_HTML_BYTES {
        return None;
    }
    let snapshot = buffer.snapshot();
    Some(move || {
        let mut html = snapshot.to_text();
        html.push_str(final_eol);
        html
    })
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
        let Some(prepare) = prepare_html(tab.host.editor().document()) else {
            self.notify("HTML snapshot is larger than 512 KiB.".to_owned());
            return true;
        };

        let existing = self.html_preview_for(source);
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
        self.wiring.hub().compute(prepare, move |html| {
            inbox.push(Mail::HtmlPreview(serial, html), &waker);
        });
        true
    }

    pub(crate) fn html_preview_for(&self, source: u64) -> Option<u64> {
        self.views.list.iter().find_map(|view| {
            matches!(&view.body, Body::Browser(browser) if browser.source_file() == Some(source))
                .then_some(view.serial)
        })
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
    use super::{Document, MAX_STATIC_HTML_BYTES, is_html, prepare_html};

    #[test]
    fn html_snapshot_preserves_the_source_terminator() {
        let content = "<!doctype html><title>Résumé</title><body>";
        for ending in ["", "\n", "\r\n"] {
            let source = format!("{content}{ending}");
            let document = Document::new(&source);
            let prepare = prepare_html(&document).expect("small snapshot");
            assert_eq!(prepare(), source);
        }
    }

    #[test]
    fn html_snapshot_counts_the_terminator_against_its_byte_limit() {
        let source = format!("{}\r\n", "é".repeat((MAX_STATIC_HTML_BYTES - 2) / 2));
        let document = Document::new(&source);
        let prepare = prepare_html(&document).expect("exact byte limit");
        assert_eq!(prepare(), source);

        let oversized = format!(" {source}");
        assert_eq!(oversized.len(), MAX_STATIC_HTML_BYTES + 1);
        assert!(prepare_html(&Document::new(&oversized)).is_none());
    }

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
