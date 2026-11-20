//! A browser tab belongs to the viewing Mac and its opening session.
#[cfg(feature = "native-browser")]
mod grant;
#[cfg(feature = "native-browser")]
pub(crate) mod native;

use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::app::Desk;
use crate::chrome::controls;
use crate::theme::{height, space};
use crate::views::Body;

/// Desk owns the chrome while WebKit owns the document and history.
pub struct BrowserTab {
    #[cfg(feature = "native-browser")]
    grant: grant::Grant,
    address: TextFieldState,
    viewport: Option<Id>,
    focus_address: bool,
    #[cfg(feature = "native-browser")]
    command: Option<ev_host::BrowserCommand>,
    #[cfg(feature = "native-browser")]
    history: (bool, bool),
    #[cfg(feature = "native-browser")]
    editing_address: bool,
    pub(crate) notebook: bool,
    pub(crate) title: String,
    status: &'static str,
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

    #[cfg(all(target_os = "macos", feature = "native-browser"))]
    pub(crate) fn at(url: &str) -> Self {
        let mut address = TextFieldState::bounded(4096);
        let notebook = url == ev_host::BROWSER_REVIEW_URL;
        if notebook {
            address.set_text(url);
        }
        Self {
            #[cfg(feature = "native-browser")]
            grant: Default::default(),
            address,
            viewport: None,
            focus_address: !notebook,
            notebook,
            title: if notebook {
                "Review notebook"
            } else {
                "Browser"
            }
            .into(),
            command: Some(ev_host::BrowserCommand::Open {
                url: url.to_owned(),
                notebook: None,
            }),
            history: (false, false),
            editing_address: false,
            status: "Opening page…",
        }
    }
}

impl Desk {
    pub(crate) fn browser_page(&mut self, ui: &mut Ui, serial: u64) {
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
        let mut open_notebook = false;
        ui.container(Id::new("navigation"), &row, |ui| {
            #[cfg(feature = "native-browser")]
            if tab.grant.private() {
                use crate::icons::Icon;
                for (name, label, icon, enabled, command) in [
                    (
                        "back",
                        "Back",
                        Icon::ArrowLeft,
                        tab.history.0,
                        ev_host::BrowserCommand::Back,
                    ),
                    (
                        "forward",
                        "Forward",
                        Icon::ArrowRight,
                        tab.history.1,
                        ev_host::BrowserCommand::Forward,
                    ),
                    (
                        "reload",
                        "Reload",
                        Icon::RotateCw,
                        true,
                        ev_host::BrowserCommand::Reload,
                    ),
                ] {
                    if controls::icon_button(
                        ui,
                        &mut self.marks,
                        Id::new(name),
                        label,
                        icon,
                        controls::IconButton::CONTROL.enabled(enabled),
                    ) {
                        tab.command = Some(command);
                    }
                }
            }
            if tab.notebook {
                ui.label(
                    Id::new("notebook-url"),
                    tab.address.text(),
                    &self.styles.label,
                    false,
                );
                return;
            }
            let mut field = TextFieldStyle::from_theme(ui.theme()).single_line();
            field.text = self.styles.ui;
            field.padding = Edges::xy(space::S8, (height::CONTROL - field.text.line_height) / 2.0);
            controls::field_edge(&mut field);
            let room = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("address-bar"), &room, |ui| {
                let id = Id::new("address");
                if ui.focus_requests_allowed() && std::mem::take(&mut tab.focus_address) {
                    ui.focus(id);
                    tab.address.select(0, tab.address.text().len());
                }
                let input = ui.text_field(id, &mut tab.address, "Web address", &field);
                #[cfg(feature = "native-browser")]
                {
                    tab.editing_address = input.focused && (input.changed || tab.editing_address);
                    if input.submitted {
                        tab.editing_address = false;
                        let url = tab.address.text().trim();
                        if url == ev_host::BROWSER_REVIEW_URL {
                            open_notebook = true;
                        } else {
                            tab.command = Some(ev_host::BrowserCommand::Navigate {
                                url: url.to_owned(),
                            });
                        }
                    }
                }
                #[cfg(not(feature = "native-browser"))]
                let _ = input;
            });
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
            if tab.notebook {
                tab.grant.controls(ui, &self.styles, tab.status.is_empty());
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
        {
            let title = self
                .tabs
                .find(&view.owner)
                .and_then(|at| self.tabs.get(at))
                .map_or(view.owner.id.as_ref(), |tab| tab.data.label());
            tab.grant.disclosure(ui, &self.styles, title, &view.owner);
        }
        if !tab.status.is_empty() {
            ui.label(Id::new("status"), tab.status, &self.styles.label, true);
        }
        let id = Id::new("web-content");
        tab.viewport = Some(ui.scoped(id));
        ui.group(
            id,
            Role::Group,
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
        let _ = &mut open_notebook;
    }
}
