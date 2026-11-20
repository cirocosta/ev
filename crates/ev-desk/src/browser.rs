//! A browser tab belongs to the viewing Mac and its opening session.
#[cfg(feature = "native-browser")]
mod grant;
#[cfg(feature = "native-browser")]
pub(crate) mod native;
#[cfg(feature = "native-browser")]
mod notebook;

use ev_ui::{Align, Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::app::Desk;
use crate::chrome::controls;
use crate::theme::{Styles, height, space};
use crate::views::Body;

#[cfg(feature = "native-browser")]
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
    focus_address: bool,
    #[cfg(feature = "native-browser")]
    command: Option<ev_host::BrowserCommand>,
    #[cfg(feature = "native-browser")]
    history: (bool, bool),
    #[cfg(feature = "native-browser")]
    editing_address: bool,
    pub(crate) notebook: Option<u64>,
    pub(crate) title: String,
    status: &'static str,
    #[cfg(feature = "native-browser")]
    load: Load,
}

impl BrowserTab {
    #[cfg(all(
        target_os = "macos",
        feature = "native-browser",
        feature = "native-measure"
    ))]
    pub(crate) fn measurement_viewport(&self) -> Option<Id> {
        self.viewport.filter(|_| self.status.is_empty())
    }

    #[cfg(feature = "native-browser")]
    pub(crate) fn at(url: &str, notebook: Option<u64>) -> Self {
        let mut address = TextFieldState::bounded(4096);
        if notebook.is_some() {
            address.set_text(url);
        }
        Self {
            address,
            viewport: None,
            focus_address: notebook.is_none(),
            notebook,
            title: if notebook.is_some() {
                "Review notebook"
            } else {
                "Browser"
            }
            .into(),
            command: Some(ev_host::BrowserCommand::Open {
                url: url.to_owned(),
                notebook,
            }),
            history: (false, false),
            editing_address: false,
            status: "Opening page…",
            load: Load::Loading,
        }
    }

    #[cfg(feature = "native-browser")]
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

    fn address_bar(&mut self, ui: &mut Ui, styles: &Styles) -> bool {
        if self.notebook.is_some() {
            ui.label(
                Id::new("notebook-url"),
                self.address.text(),
                &styles.label,
                false,
            );
            return false;
        }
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
            #[cfg(feature = "native-browser")]
            {
                self.editing_address = input.focused && (input.changed || self.editing_address);
            }
        });
        #[cfg(feature = "native-browser")]
        if submitted {
            self.editing_address = false;
            let url = self.address.text().trim();
            if url == ev_host::BROWSER_REVIEW_URL {
                return true;
            }
            self.command = Some(ev_host::BrowserCommand::Navigate {
                url: url.to_owned(),
            });
        }
        #[cfg(not(feature = "native-browser"))]
        let _ = submitted;
        false
    }
}

impl Desk {
    pub(crate) fn browser_page(&mut self, ui: &mut Ui, serial: u64) {
        #[cfg(feature = "native-browser")]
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
        #[cfg(feature = "native-browser")]
        let mut notebook = tab
            .notebook
            .and_then(|id| self.native_browsers.notebook_mut(id));
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S8, space::S4))
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let mut open_notebook = false;
        ui.container(Id::new("navigation"), &row, |ui| {
            #[cfg(feature = "native-browser")]
            if notebook.as_ref().is_none_or(|book| book.grant.private()) {
                tab.history_buttons(ui, &mut self.marks);
            }
            open_notebook = tab.address_bar(ui, &self.styles);
        });
        ui.container(Id::new("ownership"), &row, |ui| {
            ui.label(
                Id::new("location"),
                "On this Mac",
                &self.styles.label,
                false,
            );
            ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
            #[cfg(feature = "native-browser")]
            if let Some(book) = notebook.as_mut() {
                if book
                    .grant
                    .controls(ui, &self.styles, tab.load == Load::Ready)
                {
                    book.active = ev_host::BrowserId(serial);
                }
            } else if controls::text_button(
                ui,
                Id::new("notebook"),
                "Review notebook",
                &self.styles.ui,
                Edges::xy(space::S8, space::S4),
                true,
            ) {
                open_notebook = true;
            }
        });
        #[cfg(feature = "native-browser")]
        if let Some(book) = notebook.as_mut() {
            let title = self
                .tabs
                .find(&view.owner)
                .and_then(|at| self.tabs.get(at))
                .map_or(view.owner.id.as_ref(), |tab| tab.data.label());
            book.grant.disclosure(
                ui,
                &self.styles,
                title,
                &view.owner,
                book.active.0 == serial,
            );
        }
        status_line(ui, &self.styles, Id::new("status"), tab.status);
        let id = Id::new("web-content");
        tab.viewport = Some(ui.scoped(id));
        #[cfg(feature = "native-browser")]
        ui.native_browser_viewport(
            id,
            &Style::column().grow(),
            !covered && tab.can_focus_page(notebook.as_deref()),
        );
        #[cfg(not(feature = "native-browser"))]
        ui.group(
            id,
            ev_ui::Role::Group,
            "Browser page",
            &Style::column().grow(),
            |_| {},
        );
        #[cfg(all(target_os = "macos", feature = "native-browser"))]
        if open_notebook {
            let owner = view.owner.clone();
            self.open_browser_in(self.panes.command(), &owner, ev_host::BROWSER_REVIEW_URL);
        }
        #[cfg(not(all(target_os = "macos", feature = "native-browser")))]
        let _ = open_notebook;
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
