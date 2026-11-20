//! A browser tab belongs to the viewing Mac and its opening session.
#[cfg(feature = "native-browser")]
pub(crate) mod native;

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
    pub(crate) fn at(url: &str) -> Self {
        let mut address = TextFieldState::bounded(4096);
        if url != ev_host::BROWSER_BLANK_URL {
            address.set_text(url);
        }
        Self {
            address,
            viewport: None,
            focus_address: true,
            title: "Browser".into(),
            command: Some(ev_host::BrowserCommand::Open {
                url: url.to_owned(),
                notebook: None,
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
            #[cfg(feature = "native-browser")]
            {
                self.editing_address = input.focused && (input.changed || self.editing_address);
            }
        });
        #[cfg(feature = "native-browser")]
        if submitted {
            self.editing_address = false;
            self.command = Some(ev_host::BrowserCommand::Navigate {
                url: self.address.text().trim().to_owned(),
            });
        }
        #[cfg(not(feature = "native-browser"))]
        let _ = submitted;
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
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S8, space::S4))
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("navigation"), &row, |ui| {
            #[cfg(feature = "native-browser")]
            tab.history_buttons(ui, &mut self.marks);
            tab.address_bar(ui, &self.styles);
        });
        ui.container(Id::new("ownership"), &row, |ui| {
            ui.label(
                Id::new("location"),
                "On this Mac",
                &self.styles.label,
                false,
            );
        });
        status_line(ui, &self.styles, Id::new("status"), tab.status);
        let id = Id::new("web-content");
        tab.viewport = Some(ui.scoped(id));
        #[cfg(feature = "native-browser")]
        ui.native_browser_viewport(
            id,
            &Style::column().grow(),
            !covered && tab.load == Load::Ready,
        );
        #[cfg(not(feature = "native-browser"))]
        ui.group(
            id,
            ev_ui::Role::Group,
            "Browser page",
            &Style::column().grow(),
            |_| {},
        );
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
