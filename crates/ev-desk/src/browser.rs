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
    navigate: bool,
    status: &'static str,
}

impl BrowserTab {
    #[cfg(all(target_os = "macos", feature = "native-browser"))]
    pub(crate) fn at(url: &str) -> Self {
        let mut address = TextFieldState::bounded(4096);
        address.set_text(url);
        Self {
            #[cfg(feature = "native-browser")]
            grant: Default::default(),
            address,
            viewport: None,
            focus_address: false,
            navigate: true,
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
        ui.container(Id::new("navigation"), &row, |ui| {
            ui.label(
                Id::new("location"),
                "On this Mac",
                &self.styles.label,
                false,
            );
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
                if ui
                    .text_field(id, &mut tab.address, "Web address", &field)
                    .submitted
                {
                    #[cfg(feature = "native-browser")]
                    if !tab.grant.private() {
                        return;
                    }
                    tab.navigate = true;
                }
            });
            #[cfg(feature = "native-browser")]
            tab.grant.controls(ui, &self.styles, tab.status.is_empty());
        });
        #[cfg(feature = "native-browser")]
        tab.grant.disclosure(ui, &self.styles, &view.owner);
        let id = Id::new("web-content");
        tab.viewport = Some(ui.scoped(id));
        ui.group(
            id,
            Role::Group,
            "Browser page",
            &Style::column().grow(),
            |ui| {
                if !tab.status.is_empty() {
                    ui.label(Id::new("status"), tab.status, &self.styles.label, false);
                }
            },
        );
    }
}
