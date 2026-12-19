//! A browser tab belongs to the viewing Mac and its opening session.
pub(crate) mod native;
mod static_html;

use ev_ui::{Align, Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::app::Desk;
use crate::chrome::controls;
use crate::theme::{Styles, height, space};
use crate::views::Body;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Load {
    Loading,
    Ready,
    Failed,
}

/// Desk owns the chrome while `WebKit` owns the document and history.
pub struct BrowserTab {
    address: TextFieldState,
    viewport: Option<Id>,
    source_file: Option<u64>,
    focus_address: bool,
    command: Option<ev_host::BrowserCommand>,
    history: (bool, bool),
    editing_address: bool,
    address_hint: &'static str,
    pub(crate) title: String,
    status: &'static str,
    load: Load,
}

impl BrowserTab {
    #[cfg(all(target_os = "macos", feature = "perf"))]
    pub(crate) fn measurement_viewport(&self) -> Option<Id> {
        self.viewport.filter(|_| self.status.is_empty())
    }

    // used by the macOS viewer only
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn at(url: &str) -> Self {
        let mut address = TextFieldState::bounded(4096);
        if url != ev_host::BROWSER_BLANK_URL {
            address.set_text(url);
        }
        Self {
            address,
            viewport: None,
            source_file: None,
            focus_address: true,
            title: "Browser".into(),
            command: Some(ev_host::BrowserCommand::Open {
                url: url.to_owned(),
            }),
            history: (false, false),
            editing_address: false,
            address_hint: "",
            status: "Opening page…",
            load: Load::Loading,
        }
    }

    pub(crate) fn source_file(&self) -> Option<u64> {
        self.source_file
    }

    fn static_snapshot(source_file: u64, title: String) -> Self {
        Self {
            address: TextFieldState::bounded(4096),
            viewport: None,
            source_file: Some(source_file),
            focus_address: false,
            title,
            command: None,
            history: (false, false),
            editing_address: false,
            address_hint: "",
            status: "Preparing HTML snapshot…",
            load: Load::Loading,
        }
    }

    fn history_buttons(&mut self, ui: &mut Ui, marks: &mut Vec<crate::icons::Mark>) {
        use crate::icons::Icon;
        use ev_host::BrowserCommand;

        for (name, label, icon, enabled, command) in [
            (
                "back",
                "Back",
                Icon::ArrowLeft,
                self.history.0,
                BrowserCommand::Back,
            ),
            (
                "forward",
                "Forward",
                Icon::ArrowRight,
                self.history.1,
                BrowserCommand::Forward,
            ),
            (
                "reload",
                "Reload",
                Icon::RotateCw,
                true,
                BrowserCommand::Reload,
            ),
        ] {
            if controls::icon_button(
                ui,
                marks,
                Id::new(name),
                label,
                icon,
                controls::IconButton::CONTROL.enabled(enabled),
            ) {
                self.command = Some(command);
            }
        }
    }

    fn address_bar(&mut self, ui: &mut Ui, styles: &Styles) {
        let mut field = TextFieldStyle::from_theme(ui.theme()).single_line();
        field.text = styles.ui;
        field.padding = Edges::xy(space::S8, (height::CONTROL - field.text.line_height) / 2.0);
        controls::field_edge(&mut field);
        let room = Style::row().size(Sizing::GROW, Sizing::FIT);
        let mut submitted = false;
        ui.container(Id::new("address-bar"), &room, |ui| {
            let id = Id::new("address");
            if ui.focus_requests_allowed() && std::mem::take(&mut self.focus_address) {
                ui.focus(id);
                self.address.select(0, self.address.text().len());
            }
            let input = ui.text_field(id, &mut self.address, "Web address", &field);
            submitted = input.submitted;
            {
                self.editing_address = input.focused && (input.changed || self.editing_address);
                if input.changed || !input.focused {
                    self.address_hint = "";
                }
            }
        });
        if submitted {
            self.submit_address();
        }
    }

    fn submit_address(&mut self) {
        let input = self.address.text().trim();
        if input.is_empty() {
            return;
        }
        let Some(url) = typed_web_address(input) else {
            self.editing_address = true;
            self.address_hint = "Enter a web address, such as example.com.";
            return;
        };
        self.editing_address = false;
        self.address_hint = "";
        self.command = Some(ev_host::BrowserCommand::Navigate { url });
    }
}

fn typed_web_address(input: &str) -> Option<String> {
    if input.contains('\\') || input.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let explicit = input.split_once(':').filter(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    let rest = if let Some((_, rest)) = explicit {
        rest.strip_prefix("//")?
    } else {
        input
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    // Do not let parser recovery turn an empty authority, empty userinfo,
    // or a non-HTTP scheme (parsed as a host with an empty port) into a URL.
    if authority.is_empty() || authority.contains('@') || authority.ends_with(':') {
        return None;
    }
    let local = authority
        .split(':')
        .next()?
        .eq_ignore_ascii_case("localhost");
    let url = if explicit.is_some() {
        url::Url::parse(input)
    } else {
        let scheme = if local { "http" } else { "https" };
        url::Url::parse(&format!("{scheme}://{input}"))
    }
    .ok()?;
    if let Some(domain) = url.domain() {
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        if domain.split('.').any(str::is_empty)
            || (explicit.is_none() && !local && !domain.contains('.'))
        {
            return None;
        }
    } else if explicit.is_none() && !authority.contains(['.', '[']) {
        // Do not turn a bare integer (accepted by the parser as IPv4) into a URL.
        return None;
    }
    // Desk still sends the destination through the native navigation gate.
    (url.as_str().len() <= 4096).then(|| url.into())
}

impl Desk {
    pub(crate) fn browser_page(&mut self, ui: &mut Ui, serial: u64) {
        let covered = self.browser_covered();
        let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
        else {
            return;
        };
        let Body::Browser(tab) = &mut view.body else {
            return;
        };
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S8, space::S4))
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let mut back = false;
        ui.container(Id::new("navigation"), &row, |ui| {
            if tab.source_file.is_some() {
                back = controls::text_button(
                    ui,
                    Id::new("source"),
                    "Back to source",
                    &self.styles.ui,
                    Edges::xy(space::S8, space::S4),
                    true,
                );
                ui.label(
                    Id::new("snapshot"),
                    "Static HTML snapshot",
                    &self.styles.label,
                    false,
                );
            } else {
                tab.history_buttons(ui, &mut self.marks);
                tab.address_bar(ui, &self.styles);
            }
        });
        if !tab.address_hint.is_empty() {
            status_line(ui, &self.styles, Id::new("address-hint"), tab.address_hint);
        }
        status_line(ui, &self.styles, Id::new("status"), tab.status);
        let id = Id::new("web-content");
        tab.viewport = Some(ui.scoped(id));
        ui.native_browser_viewport(
            id,
            &Style::column().grow(),
            !covered && tab.load == Load::Ready,
        );
        if back {
            self.close_view(serial);
        }
    }
}

fn status_line(ui: &mut Ui, styles: &Styles, id: Id, text: &str) {
    if text.is_empty() {
        return;
    }
    let row = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S8, space::S4));
    ui.container(id, &row, |ui| {
        ui.label(Id::new("text"), text, &styles.label, true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_host::{BROWSER_BLANK_URL, BrowserCommand, BrowserEventKind};

    fn submit(draft: &str) -> BrowserTab {
        let mut tab = BrowserTab::at(BROWSER_BLANK_URL);
        tab.command = None;
        tab.load = Load::Ready;
        tab.status = "";
        tab.editing_address = true;
        tab.address.set_text(draft);
        tab.submit_address();
        tab
    }

    #[test]
    fn static_snapshots_do_not_offer_a_reload_after_content_stops() {
        let mut tab = BrowserTab::static_snapshot(42, "Report (Preview)".to_owned());
        assert_eq!(
            tab.load_settlement(&BrowserEventKind::ContentTerminated),
            "HTML preview stopped. Return to source and reopen it."
        );
        assert!(tab.load == Load::Failed);
    }

    #[test]
    fn submits_bare_addresses_using_the_address_bar_default() {
        for (draft, expected) in [
            (" google.com ", "https://google.com/"),
            (
                "example.test:8443/a?q=2#anchor",
                "https://example.test:8443/a?q=2#anchor",
            ),
            ("localhost:3000", "http://localhost:3000/"),
            (
                "example.test/?next=https://other.test",
                "https://example.test/?next=https://other.test",
            ),
        ] {
            let tab = submit(draft);
            assert!(
                matches!(tab.command, Some(BrowserCommand::Navigate { url }) if url == expected),
                "{draft}"
            );
            assert!(!tab.editing_address);
        }
    }

    #[test]
    fn preserves_explicit_http_and_https() {
        for url in ["http://example.test/a?b#c", "https://example.test/"] {
            let tab = submit(url);
            assert!(
                matches!(tab.command, Some(BrowserCommand::Navigate { url: dest }) if dest == url)
            );
        }
    }

    #[test]
    fn ignores_empty_submissions() {
        let tab = submit(" \t ");
        assert!(tab.command.is_none());
        assert_eq!(tab.status, "");
    }

    #[test]
    fn a_previous_load_settling_does_not_replace_the_address_hint() {
        for (event, page_status) in [
            (BrowserEventKind::Ready, ""),
            (BrowserEventKind::Failed, "Page could not load."),
        ] {
            let mut tab = BrowserTab::at(BROWSER_BLANK_URL);
            tab.command = None;
            tab.address.set_text("some words");
            tab.submit_address();
            let hint = tab.address_hint;
            assert!(hint.contains("example.com"));

            tab.status = tab.load_settlement(&event);
            assert_eq!(tab.address_hint, hint);
            assert_eq!(tab.status, page_status);
            assert_eq!(tab.address.text(), "some words");
            assert!(tab.editing_address);
            assert!(tab.command.is_none());

            tab.address.set_text("example.com");
            tab.submit_address();
            assert_eq!(tab.address_hint, "");
            assert!(
                matches!(tab.command, Some(BrowserCommand::Navigate { url }) if url == "https://example.com/")
            );
        }
    }

    #[test]
    fn invalid_addresses_leave_the_draft_editable_with_a_hint() {
        for draft in [
            " google ",
            "some words",
            "https:///example.test",
            "example.test:bogus",
            "example..test",
            "//example.test",
            "file:///tmp/example.test",
            "foo.bar://other.test",
            "localhost://other.test",
            "javascript:example.test",
            "mailto:me@example.test",
            "user:pass@example.test/a",
            "https://user@example.test/a",
            "https://@example.test/a",
        ] {
            let tab = submit(draft);
            assert!(tab.command.is_none(), "{draft}");
            assert_eq!(tab.address.text(), draft);
            assert!(tab.editing_address);
            assert!(tab.address_hint.contains("example.com"));
            assert_eq!(tab.status, "");
        }
    }
}
